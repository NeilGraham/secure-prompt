#!/bin/sh
# Install a Linux fleet node. Run as root on the node:
#   sudo ./install-node.sh BUNDLE.json NODE.json fleet-node
# BUNDLE.json comes from 'fleet-admin node add' (private keys: copy over SSH, then delete).
# NODE.json is the node config (see examples/node-linux-basalt.json).
set -eu
[ "$(id -u)" = 0 ] || { echo "run as root"; exit 1; }
BUNDLE=$1; NODECFG=$2; BIN=$3
id llm-svc >/dev/null 2>&1 || useradd --system --home-dir /var/lib/fleet-node --create-home --shell /usr/bin/nologin llm-svc
usermod -aG video,render llm-svc 2>/dev/null || true
install -d -m 755 /opt/fleet
install -m 755 "$BIN" /opt/fleet/fleet-node
install -d -m 750 -o root -g llm-svc /etc/fleet
install -m 640 -o root -g llm-svc "$BUNDLE" /etc/fleet/bundle.json
install -m 640 -o root -g llm-svc "$NODECFG" /etc/fleet/node.json
install -d -m 750 -o llm-svc -g llm-svc /var/log/fleet /var/lib/fleet-node
install -m 644 "$(dirname "$0")/fleet-node.service" /etc/systemd/system/fleet-node.service
systemctl daemon-reload
systemctl enable --now fleet-node.service
echo "Installed. Check: journalctl -u fleet-node -f ; the engine (Basalt) must listen on 127.0.0.1 only."
echo "Wake-on-LAN (NetworkManager): nmcli connection modify NAME 802-3-ethernet.wake-on-lan magic"
echo "Firewall (ufw): ufw allow in on tailscale0 to any port 8443 proto tcp"
echo "Make sure llm-svc can read the Basalt folder and model, and its API key file."
shred -u "$BUNDLE" 2>/dev/null || rm -f "$BUNDLE"
