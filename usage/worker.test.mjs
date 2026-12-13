import test from 'node:test'
import assert from 'node:assert/strict'
import { DatabaseSync } from 'node:sqlite'
import { readFileSync } from 'node:fs'
import worker from './worker.mjs'

test('accepts empty app posts only and increments exactly one platform bucket', async () => {
  const db = new DatabaseSync(':memory:')
  db.exec(readFileSync(new URL('./schema.sql', import.meta.url), 'utf8'))
  const COUNTS = {
    prepare: sql => ({ bind: platform => ({ run: () => db.prepare(sql).run(platform) }) })
  }
  const send = (path, overrides) => worker.fetch(new Request('https://example.test/v1/' + path, {
    method: 'POST', headers: { 'User-Agent': 'MagicInput' }, ...overrides
  }), { COUNTS })
  for (const path of ['mac', 'windows', 'mac']) {
    assert.equal((await send(path)).status, 204)
  }
  assert.equal((await send('mac', { method: 'GET' })).status, 405)
  assert.equal((await send('mac', { body: 'extra' })).status, 400)
  assert.equal((await send('windows', { body: '' })).status, 204)
  assert.equal((await send('mac', { headers: {} })).status, 400)
  for (const path of ['mac?name=test', 'windows/extra', 'other']) {
    assert.equal((await send(path)).status, 404)
  }
  assert.deepEqual(db.prepare("SELECT * FROM daily ORDER BY platform").all().map(r => ({ ...r })), [
    { day: new Date().toISOString().slice(0, 10), platform: 'mac', connected: 2 },
    { day: new Date().toISOString().slice(0, 10), platform: 'windows', connected: 2 }
  ])
  db.close()
})
