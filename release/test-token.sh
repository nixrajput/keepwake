#!/usr/bin/env bash
# Tests check-token.sh against a small server on this computer. No real token is used.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
cat >"$tmp/server.py" <<'P'
import base64, http.server
# token -> the repo that it can push to. A token without a repo can only read.
TOKENS = {"ghs_good": "owner/repo", "ghs_other": "owner/other", "ghs_read": None}
class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        value = self.headers.get("Authorization", "").removeprefix("Basic ")
        token = base64.b64decode(value).decode().removeprefix("x-access-token:")
        if token not in TOKENS:
            status = 401
        elif self.path == f"/{TOKENS[token]}.git/info/refs?service=git-receive-pack":
            status = 200
        else:
            status = 403
        self.send_response(status)
        self.end_headers()
    def log_message(self, *args):
        pass
server = http.server.HTTPServer(("127.0.0.1", 0), Handler)
print(server.server_port, flush=True)
server.serve_forever()
P
python3 -I "$tmp/server.py" >"$tmp/port" &
server=$!
trap 'kill "$server"; wait "$server" 2>/dev/null || true; rm -rf "$tmp"' EXIT
for _ in $(seq 100); do
    if [ -s "$tmp/port" ]; then break; fi
    sleep 0.1
done
url=http://127.0.0.1:$(cat "$tmp/port")

# $1 token, $2 expected exit code, $3 a part of the text.
check() {
    local code=0 text
    text=$(TOKEN=$1 GITHUB_SERVER_URL=$url bash "$here/check-token.sh" owner/repo 2>&1) || code=$?
    if [ "$code" -ne "$2" ] || [[ $text != *"$3"* ]] || { [ -n "$1" ] && [[ $text == *"$1"* ]]; }; then
        echo "FAILED: '$1' gave $code: $text" >&2
        exit 1
    fi
}
check ghs_good 0 "can push to owner/repo"
check ghs_read 1 "cannot push to that repo (answer 403)"
check ghs_other 1 "cannot push to that repo (answer 403)"
check ghs_ended 1 "cannot push to that repo (answer 401)"
check github_pat_old 1 "not a token of a GitHub App"
check ghp_classic 1 "not a token of a GitHub App"
check "" 1 "is not set"
echo "A token that is missing, ended, read-only, for another repo or not from a GitHub App is refused."
