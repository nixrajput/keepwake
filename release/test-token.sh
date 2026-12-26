#!/usr/bin/env bash
# Tests check-token.sh against a small server on this computer. No real token is used.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
cat >"$tmp/server.py" <<'P'
import base64, http.server, sys
# token -> status and expiry of the API, status of a push
TOKENS = {
    "good": (200, "2027-03-01 10:00:00 UTC", 200),
    "soon": (200, "2027-01-20 10:00:00 +0530", 200),
    "long": (200, "2027-06-01 10:00:00 UTC", 200),
    "forever": (200, None, 200),
    "read": (200, "2027-03-01 10:00:00 UTC", 403),
}
class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        kind, _, value = self.headers.get("Authorization", "").partition(" ")
        if kind == "Basic":
            value = base64.b64decode(value).decode().removeprefix("x-access-token:")
        status, expiry, push = TOKENS.get(value.removeprefix("github_pat_"), (401, None, 401))
        self.send_response(push if "git-receive-pack" in self.path else status)
        if expiry:
            self.send_header("GitHub-Authentication-Token-Expiration", expiry)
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
    text=$(TOKEN=$1 TODAY=2027-01-10 GITHUB_API_URL=$url GITHUB_SERVER_URL=$url \
        bash "$here/check-token.sh" owner/repo 2>&1) || code=$?
    if [ "$code" -ne "$2" ] || [[ $text != *"$3"* ]] || [[ $text == *github_pat_* ]]; then
        echo "FAILED: '$1' gave $code: $text" >&2
        exit 1
    fi
}
check github_pat_good 0 "works until 2027-03-01"
check github_pat_soon 0 "::warning::"
check github_pat_long 1 "in 142 days. The limit is 90"
check github_pat_forever 1 "never expires"
check github_pat_read 1 "cannot push to that repo (answer 403)"
check github_pat_old 1 "expired or deleted"
check ghp_classic 1 "not a fine-grained token"
check "" 1 "is not set"
echo "A token that is old, too long-lived, read-only or missing is refused."
