#!/bin/sh
# Two hosts behind two NAT routers, and a relay on the internet between them,
# built from network namespaces without root. A node runs on one host and a
# client on the other; the client first knows the node only by its endpoint id
# and the relay, and prints how long each step took.
#
#   cargo build --release --examples -p mesh-transport
#   crates/mesh-transport/nat-lab.sh easy   # routers keep a port per host
#   crates/mesh-transport/nat-lab.sh hard   # routers pick a port per flow
#
# "easy" lets hole punching work. "hard" randomises the source port for every
# destination, which defeats it, so traffic has to stay on the relay.
set -eu

mode=${1:-easy}
examples=${EXAMPLES:-target/release/examples}
work=${WORK:-target/nat-lab}

# Re-run inside new user, network and mount namespaces, where we are root.
if [ -z "${IN_LAB:-}" ]; then
    exec env IN_LAB=1 unshare --user --map-root-user --net --mount "$0" "$@"
fi

mkdir -p "$work"
rm -rf "$work/node"
pids=""
cleanup() { kill $pids 2>/dev/null || true; }
trap cleanup EXIT

# Starts a process that keeps a network namespace of its own alive and leaves
# its pid in `namespace`.
new_namespace() {
    unshare --net sleep 600 &
    namespace=$!
    pids="$pids $!"
}

# Runs a command in the network namespace kept alive by process `$1`.
inside() {
    target=$1
    shift
    nsenter --target "$target" --net "$@"
}

ip link set lo up
# This namespace is the internet: it passes packets between the routers.
sysctl -q -w net.ipv4.ip_forward=1
new_namespace; router_a=$namespace
new_namespace; router_b=$namespace
new_namespace; host_a=$namespace
new_namespace; host_b=$namespace
sleep 0.5

# The internet (this namespace) reaches each router's WAN side.
ip link add ra type veth peer name wan netns "$router_a"
ip link add rb type veth peer name wan netns "$router_b"
ip addr add 10.0.1.1/24 dev ra
ip addr add 10.0.2.1/24 dev rb
ip link set ra up
ip link set rb up

# Each router has a LAN with one host behind it.
inside "$router_a" ip link add lan type veth peer name eth0 netns "$host_a"
inside "$router_b" ip link add lan type veth peer name eth0 netns "$host_b"

setup_router() {
    router=$1 wan=$2 gateway=$3 lan=$4
    inside "$router" ip link set lo up
    inside "$router" ip addr add "$wan/24" dev wan
    inside "$router" ip addr add "$lan.1/24" dev lan
    inside "$router" ip link set wan up
    inside "$router" ip link set lan up
    inside "$router" ip route add default via "$gateway"
    inside "$router" sysctl -q -w net.ipv4.ip_forward=1
    # A home router keeps no state for packets nobody asked for. Without this,
    # a probe that arrives first makes Linux reserve the port the host's own
    # probe needs, and the router moves it to another port.
    inside "$router" nft add table ip firewall
    inside "$router" nft add chain ip firewall input '{ type filter hook input priority 0; }'
    inside "$router" nft add rule ip firewall input iifname wan ct state new drop
    inside "$router" nft add table ip nat
    inside "$router" nft add chain ip nat post '{ type nat hook postrouting priority 100; }'
    if [ "$mode" = hard ]; then
        inside "$router" nft add rule ip nat post oifname wan masquerade random
    else
        inside "$router" nft add rule ip nat post oifname wan masquerade
    fi
}

setup_host() {
    host=$1 address=$2 gateway=$3
    inside "$host" ip link set lo up
    inside "$host" ip addr add "$address/24" dev eth0
    inside "$host" ip link set eth0 up
    inside "$host" ip route add default via "$gateway"
}

setup_router "$router_a" 10.0.1.2 10.0.1.1 192.168.1
setup_router "$router_b" 10.0.2.2 10.0.2.1 192.168.2
setup_host "$host_a" 192.168.1.2 192.168.1.1
setup_host "$host_b" 192.168.2.2 192.168.2.1

"$examples/relay" 10.0.1.1 >"$work/relay.log" 2>&1 &
pids="$pids $!"
sleep 1

inside "$host_a" "$examples/nat_node" "$work/node" https://10.0.1.1:3443 >"$work/node.log" 2>&1 &
pids="$pids $!"
for _ in $(seq 1 50); do
    grep -q "node id" "$work/node.log" 2>/dev/null && break
    sleep 0.2
done
endpoint_id=$(grep '^endpoint id ' "$work/node.log" | cut -d' ' -f3)

echo "mode: $mode, node behind 192.168.1.1, client behind 192.168.2.1"
inside "$host_b" "$examples/nat_client" "$endpoint_id" https://10.0.1.1:3443
