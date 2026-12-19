#!/usr/bin/env bash
source "$(dirname "${BASH_SOURCE[0]}")/a.sh"

if [[ $# -eq 0 ]]; then
    HOST="127.0.0.1"
    PORT=6769
elif [[ $# -eq 2 && "$1" == "p" && "$2" =~ ^[0-9]+$ ]]; then
    HOST="0.0.0.0"
    PORT="$2"
else
    echo "Usage: $(basename "$0") [p <port>]" >&2
    exit 1
fi

(cd landing && \
exec python3 -c "import os, sys, http.server as h
class H(h.SimpleHTTPRequestHandler):
    def log_message(self, *a): pass
    def end_headers(self):
        self.send_header('Cache-Control', 'no-store, no-cache, must-revalidate')
        super().end_headers()
    def translate_path(self, path):
        if path.split('?')[0] == '/css/monochrome.css': return os.path.abspath('../frontend/css/monochrome.css')
        lp = super().translate_path(path)
        return lp + '.html' if not os.path.exists(lp) and os.path.exists(lp + '.html') else lp
try:
    with h.ThreadingHTTPServer((sys.argv[1], int(sys.argv[2])), H) as s:
        print(f'http://{s.server_address[0]}:{s.server_address[1]}', flush=True)
        s.serve_forever()
except KeyboardInterrupt: pass" "$HOST" "$PORT"
)
