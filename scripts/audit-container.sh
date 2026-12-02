#!/usr/bin/env bash
# Inventory the final runtime filesystem, including distro and vendored packages.
set -euo pipefail
image=${1:?image required}
arch=${2:?architecture required}
directory=${3:?output directory required}
mkdir -p "$directory"
case "$arch" in
    amd64) digest=fb7dab19a8bd9bbe5c3189f09d4b7ee1820c9553a23bac202648a56efd2f6ee8 ;;
    arm64) digest=983d22fbad9724514e3fcc6acc83b5fa64c5ffa6b0d9f510028f22c1b223ff81 ;;
    *) echo "Unknown scanner architecture" >&2; exit 2 ;;
esac
scanner=$(mktemp)
trap 'rm -f -- "$scanner"' EXIT
curl -fsSL --retry 3 "https://github.com/google/osv-scanner/releases/download/v2.7.1/osv-scanner_linux_$arch" -o "$scanner"
echo "$digest  $scanner" | sha256sum -c -
chmod 700 "$scanner"
scan() {
    local report=$1 mode=$2 result=0
    shift 2
    "$scanner" scan "$mode" --all-packages --no-call-analysis go --no-call-analysis rust \
        --format json --output-file "$report" "$@" || result=$?
    # OSV returns 1 for advisory matches. Retain the evidence for release review.
    if ((result != 0 && result != 1)); then return "$result"; fi
    jq -e '[.results[]?.packages[]?] | length > 0' "$report" >/dev/null
    jq -r '[.results[].packages[]] | "\(length) package records, \(map(select((.vulnerabilities // []) | length > 0)) | length) with advisory matches"' "$report"
}
docker run --rm -i --read-only --network none --cap-drop=ALL --security-opt=no-new-privileges \
    --entrypoint /usr/local/bin/node "$image" --input-type=module - < scripts/container-npm-sbom.mjs > "$directory/npm.cdx.json"
scan "$directory/image.json" image "$image"
scan "$directory/npm.json" source --sbom "$directory/npm.cdx.json"
