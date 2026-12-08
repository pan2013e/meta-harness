#!/usr/bin/env bash
# Validate a deployment bundle exported by Buildx or copied from a release image.
set -euo pipefail
cd -- "${1:?deployment bundle directory required}"
export MH_REMOTE_PORT=4411

for asset in deploy/packages.json deploy/tailscale/serve.json \
  deploy/egress/squid.conf deploy/egress/mihomo.example.yaml \
  scripts/share-workspace.mjs scripts/update-container.mjs docs/REMOTE.md; do
  test -s "$asset" || { printf 'Missing deployment asset %s\n' "$asset" >&2; exit 1; }
done

check_stack() {
  local transport=$1 fuse=$2 profile=$3
  shift 3
  printf 'Checking %s with FUSE %s and AppArmor override %s\n' "$transport" "$fuse" "$profile"
  docker compose --profile share -f compose.yaml "$@" config --format json |
    jq -e --arg transport "$transport" --argjson fuse "$fuse" --argjson profile "$profile" '
      def require($condition; $message): if $condition then . else error($message) end;
      def device_mapping:
        if type == "object" then [.source, .target, .permissions] | join(":") else . end;

      .services as $services | $services.app as $app | $services.share as $share
      | require($app.environment.MH_REMOTE_TRANSPORT == (if $transport == "published" then "published-https" else "loopback" end);
          "app lost its transport")
      | require($app.read_only == true and ($app.privileged // false) == false and $app.cap_drop == ["ALL"];
          "app lost its base isolation")
      | require(($app.volumes | map({type, source, target}) | sort_by(.source)) == [
          {type:"volume", source:"runtime", target:"/home/node"},
          {type:"volume", source:"workspace", target:"/workspace"}
        ]; "app lost its persistent volumes")
      | require(if $transport == "published" then
          ($app.ports | length == 1 and .[0].host_ip == "127.0.0.1" and .[0].target == 4410 and (.[0].published | tostring) == "4411")
        else (($app.ports // []) | length == 0) end; "app port exposure changed")
      | require(($app.network_mode // "") == (if $transport == "tailnet" then "service:tailscale" else "" end)
          and ($services | has("tailscale")) == ($transport == "tailnet"); "app lost its expected network")
      | require($share.network_mode == (if $transport == "loopback" then "service:app" else "none" end)
          and $share.cap_add == ["CHOWN"] and $share.cap_drop == ["ALL"]
          and $share.security_opt == ["no-new-privileges:true"] and ($share.devices // []) == [];
          "the share helper lost its isolation")
      | require((($app.devices // []) | map(device_mapping)) == (if $fuse then ["/dev/fuse:/dev/fuse:rw"] else [] end)
          and ($app.cap_add // []) == (if $fuse then ["SYS_ADMIN"] else [] end); "app has unexpected FUSE permissions")
      | require(($app.security_opt // []) == (if $profile then ["apparmor=meta-harness-fuse-test"]
          elif $fuse then [] else ["no-new-privileges:true"] end); "app has unexpected security options")
      | true
    ' >/dev/null
}

check_stack published false false
check_stack published true false -f compose.fuse.yaml
check_stack loopback false false -f compose.loopback.yaml
check_stack loopback true false -f compose.loopback.yaml -f compose.fuse.yaml
check_stack tailnet false false -f compose.tailscale.yaml
check_stack tailnet true false -f compose.tailscale.yaml -f compose.fuse.yaml

apparmor_override=$(mktemp)
trap 'rm -f -- "$apparmor_override"' EXIT
cat > "$apparmor_override" <<'YAML'
services:
  app:
    security_opt:
      - apparmor=meta-harness-fuse-test
YAML
check_stack tailnet true true -f compose.tailscale.yaml -f compose.fuse.yaml -f "$apparmor_override"

check_egress_stack() {
  local override=$1 expected_proxy=$2 expect_readonly=$3 fuse=$4
  shift 4
  printf 'Checking egress stack %s with FUSE %s\n' "$override" "$fuse"
  docker compose --profile share -f compose.yaml -f compose.loopback.yaml -f "$override" "$@" config --format json |
    jq -e --arg proxy "$expected_proxy" --argjson readonly "$expect_readonly" --argjson fuse "$fuse" '
      def require($condition; $message): if $condition then . else error($message) end;
      .services as $services
      | $services.app as $app
      | $services["egress-proxy"] as $egress
      | require(($app.ports // []) | length == 0; "isolated app must not expose host ports")
      | require(($app.networks | keys) == ["egress"]; "app must attach only to egress network")
      | require(.networks.egress.internal == true; "egress network must be internal")
      | require($app.environment.MH_OUTBOUND_PROXY_FAIL_CLOSED == "1"; "app must enforce fail-closed proxy")
      | require($app.environment.MH_OUTBOUND_PROXY == $proxy; "app has unexpected default egress proxy")
      | require($egress.cap_drop == ["ALL"] and $egress.security_opt == ["no-new-privileges:true"];
          "egress-proxy lost hardening options")
      | require(($egress.read_only // false) == $readonly; "egress-proxy has unexpected read_only setting")
      | require(($egress.networks | keys | sort) == ["egress", "egress_upstream"];
          "egress-proxy must bridge egress and egress_upstream")
      | require(($app.cap_add // []) == (if $fuse then ["SYS_ADMIN"] else [] end);
          "egress stack lost FUSE capability expectation")
      | true
    ' >/dev/null
}

check_egress_stack compose.egress.yaml "http://egress-proxy:3128" false false
check_egress_stack compose.egress.yaml "http://egress-proxy:3128" false true -f compose.fuse.yaml
check_egress_stack compose.egress-mihomo.yaml "http://egress-proxy:7890" true false
check_egress_stack compose.egress-mihomo.yaml "http://egress-proxy:7890" true true -f compose.fuse.yaml
