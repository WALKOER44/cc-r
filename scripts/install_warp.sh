#!/usr/bin/env bash
# Install & connect Cloudflare WARP (IP guard) on Debian/Ubuntu.
set -euo pipefail
if ! command -v warp-cli >/dev/null 2>&1; then
  echo "[*] Install Cloudflare WARP..."
  sudo mkdir -p /usr/share/keyrings
  curl -fsSL https://pkg.cloudflareclient.com/pubkey.gpg \
    | sudo gpg --yes --dearmor --output /usr/share/keyrings/cloudflare-warp-archive-keyring.gpg
  CODENAME="$(. /etc/os-release && echo "${VERSION_CODENAME:-noble}")"
  echo "deb [arch=amd64 signed-by=/usr/share/keyrings/cloudflare-warp-archive-keyring.gpg] https://pkg.cloudflareclient.com/ ${CODENAME} main" \
    | sudo tee /etc/apt/sources.list.d/cloudflare-client.list >/dev/null
  sudo apt-get update
  sudo apt-get install -y cloudflare-warp
fi
sudo systemctl enable --now warp-svc
warp-cli --accept-tos registration new >/dev/null 2>&1 || true
warp-cli --accept-tos connect >/dev/null 2>&1 || true
sleep 2
warp-cli --accept-tos status
