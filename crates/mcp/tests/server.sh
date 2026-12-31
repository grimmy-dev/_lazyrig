# A small MCP server for the tests. It writes its own id and the one of a helper that it starts.
echo $$ > pid
sleep 300 &
echo $! > helper
echo "ready to serve" >&2
answer() { printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$1"; }
while read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      answer '{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"fake","version":"1"}}' ;;
    *'"method":"tools/list"'*)
      echo list >> lists
      answer '{"tools":[{"name":"env","description":"Shows values","inputSchema":{"type":"object"}},{"name":"slow","inputSchema":{"type":"object"}}]}' ;;
    *'"name":"env"'*)
      answer "{\"content\":[{\"type\":\"text\",\"text\":\"$PLAIN $TOKEN ${CARGO_MANIFEST_DIR:-hidden}\"},{\"type\":\"image\",\"data\":\"AAAAAAAA\",\"mimeType\":\"image/png\"}]}" ;;
    *'"name":"nap"'*) sleep 0.6; answer '{"content":[]}' ;;
    *'"name":"die"'*) exit 1 ;;
    *'"name":"mute"'*) kill "$(cat helper)"; exec >&-; sleep 60 ;;
    *'"name":"wrong"'*)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32602,"message":"no such field"}}\n' "$id" ;;
  esac
done
