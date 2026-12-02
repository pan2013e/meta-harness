#!/bin/sh
set -eu
umask 077
# Point the ACP drivers and version probes at the same installed CLIs.
export CODEX_PATH="${CODEX_PATH:-$(command -v codex)}"
export CLAUDE_CODE_EXECUTABLE="${CLAUDE_CODE_EXECUTABLE:-$(command -v claude)}"

if [ "$#" -gt 0 ]; then exec "$@"; fi

case "${MH_REMOTE_TRANSPORT:-loopback}" in
    loopback) exec /usr/local/bin/meta-harness serve --no-open --no-tray --bind 127.0.0.1:4410 ;;
    published-https) ;;
    *) echo "Unknown MH_REMOTE_TRANSPORT" >&2; exit 2 ;;
esac

# A private upstream certificate lets an existing HTTPS proxy verify this hop.
tls="$HOME/.local/share/meta-harness/tls"
/usr/bin/mkdir -p "$tls"
if [ ! -s "$tls/cert.pem" ] || [ ! -s "$tls/key.pem" ]; then
    (
     staging=$(/usr/bin/mktemp -d "$tls/.new-identity.XXXXXXXX")
     trap '/usr/bin/rm -f -- "$staging/key.pem" "$staging/cert.pem"; /usr/bin/rmdir -- "$staging"' EXIT
     /usr/bin/openssl req -x509 -newkey rsa:3072 -nodes -days 365 \
         -subj "/CN=localhost" -addext "subjectAltName=DNS:localhost,IP:127.0.0.1" \
         -keyout "$staging/key.pem" -out "$staging/cert.pem"
     /usr/bin/mv -T "$staging/key.pem" "$tls/key.pem"
     /usr/bin/mv -T "$staging/cert.pem" "$tls/cert.pem")
fi
exec /usr/local/bin/meta-harness serve --no-open --no-tray --bind 0.0.0.0:4410 \
    --tls-cert "$tls/cert.pem" --tls-key "$tls/key.pem"
