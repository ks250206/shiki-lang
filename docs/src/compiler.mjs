// The guide and Playground share compiled code. Each ordinary run still gets
// its own WASI instance, memory, in-memory filesystem and output streams.
let compilation

export function loadCompiler() {
  compilation ??= fetch(import.meta.env.BASE_URL + 'shiki.wasm')
    .then(compileResponse)
    .catch(error => {
      compilation = undefined
      throw error
    })
  return compilation
}

export async function compileResponse(response) {
  if (!response.ok) throw new Error('Shiki を読み込めませんでした。')
  // Streaming requires the exact Wasm MIME type. A static file server can
  // also serve application/octet-stream; read that response just once.
  if (typeof WebAssembly.compileStreaming === 'function' &&
      response.headers.get('Content-Type')?.toLowerCase() === 'application/wasm') {
    return WebAssembly.compileStreaming(response)
  }
  return WebAssembly.compile(await response.arrayBuffer())
}
