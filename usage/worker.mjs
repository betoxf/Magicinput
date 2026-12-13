// One integer per UTC date and platform. No device identifier, raw events or request logs.
export default {
  async fetch(request, env) {
    const url = new URL(request.url)
    const platform = /^\/v1\/(mac|windows)$/.exec(url.pathname)?.[1]
    if (!platform || url.search) return new Response(null, { status: 404 })
    if (request.method !== 'POST') return new Response(null, { status: 405 })
    if (request.headers.get('User-Agent') !== 'MagicInput' || (request.body && !(await request.body.getReader().read()).done)) {
      return new Response(null, { status: 400 })
    }
    await env.COUNTS.prepare(
      "INSERT INTO daily(day, platform, connected) VALUES(date('now'), ?, 1) " +
      "ON CONFLICT(day, platform) DO UPDATE SET connected = connected + 1"
    ).bind(platform).run()
    return new Response(null, { status: 204 })
  }
}
