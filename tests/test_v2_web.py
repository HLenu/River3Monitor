"""Execute the rendered dashboard polling script against a small DOM stub."""

import shutil
import subprocess
import unittest

from ecoflow.web.server import render_page


@unittest.skipUnless(shutil.which("node"), "Node.js required for dashboard JS test")
class TestWebDashboard(unittest.TestCase):
    def test_poll_updates_cards_and_sample_time(self):
        page = render_page({"ts": 100, "updated": "1970-01-01 00:01:40"})
        script = r"""
const assert = require('node:assert/strict');
const vm = require('node:vm');
const html = require('node:fs').readFileSync(0, 'utf8');
const nodes = Object.fromEntries([...html.matchAll(/id="([\w]+)"/g)]
  .map(([, id]) => [id, {textContent: '', style: {}}]));
let draws = 0, now = 110, poll, response;
const noop = () => {};
nodes.c.getContext = () => ({clearRect: () => draws++, fillText: noop,
  beginPath: noop, moveTo: noop, lineTo: noop, stroke: noop, fillRect: noop});
vm.runInNewContext(html.split('<script>')[1].split('</script>')[0], {
  document: {getElementById: id => nodes[id]},
  location: {search: '?t=test'}, Date: {now: () => now * 1000},
  setInterval: (fn, ms) => { assert.equal(ms, 5000); poll = fn; },
  fetch: async url => { assert.equal(url, 'api/status?t=test'); return response; },
});
const values = () => ['grid', 'soc', 'out_w', 'in_w', 'remain_min', 'updated', 'ago']
  .map(id => nodes[id].textContent);
const reply = data => ({ok: true, json: async () => data});
(async () => {
  assert.equal(nodes.ago.textContent, '10 秒前采样');
  const first = {ts: 108, updated: '1970-01-01 00:01:48', grid_text: '市电正常',
    soc: 96, out_w: 80, in_w: 120, remain_min: 180, temp: 28, source: 'ble',
    device: 'RIVER 3', series: {points: [{soc: 96, out_w: 80}]}};
  response = reply(first);
  await poll();
  assert.deepEqual(values(), ['市电正常', '96%', '80 W', '120 W', '180 分',
    first.updated, '2 秒前采样']);
  assert.equal(nodes.grid.style.background, '#2f855a');
  now = 120;
  const second = {...first, ts: 115, updated: '1970-01-01 00:01:55',
    grid_text: '停电中（电池供电）', soc: 82, out_w: 140, in_w: 0, remain_min: 85,
    series: {points: [{soc: 82, out_w: 140}]}};
  response = reply(second);
  await poll();
  const expected = ['停电中（电池供电）', '82%', '140 W', '0 W', '85 分',
    second.updated, '5 秒前采样'];
  assert.deepEqual(values(), expected);
  assert.equal(nodes.grid.style.background, '#c53030');
  assert.equal(draws, 3);
  now = 125;
  for (const bad of [reply(first), {ok: false}, reply({ts: 0})]) {
    response = bad;
    await poll();
    assert.deepEqual(values(), [...expected.slice(0, -1), '10 秒前采样']);
  }
  assert.equal(draws, 3);
  response = reply({...second, ts: 125, updated: '1970-01-01 00:02:05',
    grid_text: '通信中断', soc: null, out_w: null, in_w: null, remain_min: null});
  await poll();
  assert.deepEqual(values(), ['通信中断', '—', '—', '—', '—',
    '1970-01-01 00:02:05', '0 秒前采样']);
  assert.equal(nodes.grid.style.background, '#4a5568');
})().catch(error => { console.error(error); process.exitCode = 1; });
"""
        result = subprocess.run(
            [shutil.which("node"), "-e", script], input=page, text=True,
            encoding="utf-8", capture_output=True, timeout=15,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
