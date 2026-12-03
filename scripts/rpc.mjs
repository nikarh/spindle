// Calls one method of a running server's RPC and prints the result: node scripts/rpc.mjs <method> [params JSON] [url]
const [method, params, url = 'ws://127.0.0.1:7390/api/ws'] = process.argv.slice(2)
const ws = new WebSocket(url)
ws.onopen = () => ws.send(JSON.stringify({ id: '1', method, ...(params ? { params: JSON.parse(params) } : {}) }))
ws.onmessage = (m) => {
  const msg = JSON.parse(m.data)
  if (msg.id !== '1') return
  console.log(JSON.stringify(msg.type === 'error' ? msg.error : msg.result, null, 1))
  ws.close()
}
ws.onerror = (e) => {
  console.error(e.message ?? e)
  process.exit(1)
}
