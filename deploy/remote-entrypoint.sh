#!/bin/sh
set -eu
# Point the ACP drivers and version probes at the same installed CLIs.
export CODEX_PATH="${CODEX_PATH:-$(command -v codex)}"
export CLAUDE_CODE_EXECUTABLE="${CLAUDE_CODE_EXECUTABLE:-$(command -v claude)}"

if [ "$#" -gt 0 ]; then exec "$@"; fi

case "${MH_REMOTE_TRANSPORT:-loopback}" in
    loopback) exec meta-harness serve --no-open --no-tray --bind 127.0.0.1:4410 ;;
    published-https) ;;
    *) echo "Unknown MH_REMOTE_TRANSPORT" >&2; exit 2 ;;
esac

# A private upstream certificate lets an existing HTTPS proxy verify this hop.
tls="$HOME/.local/share/meta-harness/tls"
mkdir -p "$tls"
if [ ! -s "$tls/cert.pem" ] || [ ! -s "$tls/key.pem" ]; then
    (umask 077
     openssl req -x509 -newkey rsa:3072 -nodes -days 365 \
         -subj "/CN=localhost" -addext "subjectAltName=DNS:localhost,IP:127.0.0.1" \
         -keyout "$tls/key.tmp" -out "$tls/cert.tmp"
     mv "$tls/key.tmp" "$tls/key.pem"
     mv "$tls/cert.tmp" "$tls/cert.pem")
fi
exec meta-harness serve --no-open --no-tray --bind 0.0.0.0:4410 \
    --tls-cert "$tls/cert.pem" --tls-key "$tls/key.pem"
