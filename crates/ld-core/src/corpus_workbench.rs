//! Self-contained HTML workbench port of `utterances.corpus_workbench_html`.
//!
//! Generated from CPython output; **do not edit by hand** — regenerate with
//! the same script. The Python function returns a static triple-quoted
//! string (no interpolation, no DB access); this port reproduces it
//! byte-for-byte as a raw string literal (safe: the content contains no
//! `"#` sequence and no backslashes).
//!
//! The HTML-escaping helper (`esc`), the empty-data fallback card and the
//! client-side ordering all live inside this static string, so string
//! fidelity is the whole compatibility contract.

/// Byte-identical to `utterances.corpus_workbench_html()`.
pub fn corpus_workbench_html() -> &'static str {
    WORKBENCH_HTML
}

/// Generated static content (raw string literal).
const WORKBENCH_HTML: &str = r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>LocalDictation 语音语料对照台（豆包 / 人工复核）</title>
<style>
  body { font-family: -apple-system, BlinkMacSystemFont, "PingFang SC", sans-serif; max-width: 980px; margin: 20px auto; padding: 0 16px; color: #1d232a; background: #f6f8fa; }
  h1 { font-size: 20px; margin-bottom: 6px; }
  .sub { color: #57606a; font-size: 13px; margin-bottom: 16px; }
  .bar, .card { background: #fff; border: 1px solid #d0d7de; border-radius: 10px; padding: 14px; margin-bottom: 14px; }
  .row { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
  .pill { background: #eaeef2; border-radius: 999px; padding: 3px 10px; font-size: 12px; }
  .pill.err { background: #ffebe9; color: #cf222e; }
  .pill.ok { background: #dafbe1; color: #1a7f37; }
  button, select, input { font-size: 13px; padding: 6px 10px; border-radius: 6px; border: 1px solid #d0d7de; background: #fff; cursor: pointer; }
  button.primary { background: #0969da; color: #fff; border-color: #0969da; }
  button.good { background: #1a7f37; color: #fff; border-color: #1a7f37; }
  textarea { width: 100%; box-sizing: border-box; font-size: 14px; padding: 8px; border-radius: 6px; border: 1px solid #d0d7de; margin-top: 6px; }
  audio { width: 100%; height: 34px; margin: 8px 0; }
  .meta { font-size: 12px; color: #57606a; margin-bottom: 6px; }
  .mono { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; }
</style>
</head>
<body>
  <h1>LocalDictation 语音语料对照台</h1>
  <div class="sub">每条录音与 X-ASR 识别结果已存档。把光标点进下方「对照框」用 Mac 豆包输入法输入/口述正确文本，点击保存即可自动做平翘舌/前后鼻音/同音字分类并反哺离线热词。</div>
  <div class="bar">
    <div class="row">
      <select id="statusFilter">
        <option value="">全部记录</option>
        <option value="unreviewed">待复核</option>
        <option value="errors">仅识别有误 (已纠正/豆包差异)</option>
        <option value="matched">完全一致 (回归基线)</option>
      </select>
      <input id="apiKey" type="password" placeholder="可选 API Key">
      <button onclick="loadAll()">刷新</button>
      <a href="/v1/utterances?limit=200" target="_blank"><button type="button">导出 JSON</button></a>
    </div>
    <p><a href="/lexicon-transfer">下载个人词库到手机</a></p>
    <div id="stats" class="row" style="margin-top:10px"></div>
  </div>
  <div id="list"></div>
<script>
const keyEl = document.getElementById('apiKey');
localStorage.removeItem('ld_api_key');
keyEl.addEventListener('change', loadAll);
const baselineById = new Map();
const audioObjects = new Set();
function headers() {
  const h = {'Content-Type': 'application/json'};
  const k = keyEl.value.trim();
  if (k) h['Authorization'] = 'Bearer ' + k;
  return h;
}
function esc(s) {
  return String(s || '').replace(/[&<>"]/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));
}
async function loadAll() {
  const st = document.getElementById('statusFilter').value;
  const [statsResp, listResp] = await Promise.all([
    fetch('/v1/utterances/stats', {headers: headers()}),
    fetch('/v1/utterances?limit=50' + (st ? '&status=' + encodeURIComponent(st) : ''), {headers: headers()})
  ]);
  const sEl = document.getElementById('stats');
  if (!statsResp.ok || !listResp.ok) {
    sEl.textContent = '无法读取语料，请核对访问密钥';
    document.getElementById('list').replaceChildren();
    return;
  }
  const stats = await statsResp.json();
  const listData = await listResp.json();
  sEl.innerHTML = `<span class="pill">总数 ${stats.total || 0}</span>` +
    `<span class="pill">音频占用 ${stats.audio_mb || 0} MB</span>` +
    Object.entries(stats.by_status || {}).map(([k, v]) => `<span class="pill">${esc(k)}: ${v}</span>`).join('') +
    (stats.by_error_category || []).map(c => `<span class="pill err">${esc(c.label)}: ${c.count}</span>`).join('');

  const channels = stats.pronunciation_channels || [];
  if (channels.length) {
    sEl.innerHTML += '<details><summary>近音差异（本地识别 → 参考文本）</summary>' +
      channels.map(c => `<span class="pill">${esc(c.label)} ${esc(c.recognized)} → ${esc(c.reference)} · ${c.count}</span>`).join('') +
      '</details>';
  }

  const el = document.getElementById('list');
  for (const url of audioObjects) URL.revokeObjectURL(url);
  audioObjects.clear();
  baselineById.clear();
  el.innerHTML = (listData.utterances || []).map(u => {
    baselineById.set(u.id, u.final_text || u.raw_text);
    const t = new Date(Math.floor(u.created_at / 1e6)).toLocaleString();
    const ref = u.revised_text || u.teacher_text || u.final_text;
    const cat = u.error_category ? `<span class="pill ${u.error_category === 'matched' ? 'ok' : 'err'}">${esc(u.error_category_label || u.error_category)}</span>` : `<span class="pill">${esc(u.status)}</span>`;
    return `<div class="card">
      <div class="meta">${esc(t)} · ${esc(u.app_id || 'unknown')} · ${u.audio_ms}ms / decode ${u.decode_ms}ms · ${cat}</div>
      <div><b>X-ASR 输出：</b>${esc(u.final_text || u.raw_text)}</div>
      ${u.raw_text && u.raw_text !== u.final_text ? `<div class="meta">原始模型输出：${esc(u.raw_text)}</div>` : ''}
      ${u.wrong_span ? `<div class="meta err">差异：${esc(u.wrong_span)} → ${esc(u.right_span)} (CER ${(u.cer * 100).toFixed(1)}%)</div>` : ''}
      ${u.has_audio ? `<button onclick="playAudio('${u.id}')" id="play-${u.id}">播放录音</button><audio controls hidden id="audio-${u.id}"></audio>` : '<div class="meta">无音频文件</div>'}
      <textarea id="txt-${u.id}" rows="2" placeholder="光标点这里用豆包输入法输入或粘贴正确文本">${esc(ref)}</textarea>
      <div class="row" style="margin-top:8px">
        <button class="primary" onclick="saveLabel('${u.id}', 'doubao-mac', true)">保存豆包/人工对照并学习词库</button>
        <button onclick="saveLabel('${u.id}', 'doubao-mac', false)">仅记录对照与错因</button>
        <button class="good" onclick="markMatched('${u.id}')">标为完全正确</button>
      </div>
    </div>`;
  }).join('') || '<div class="card">暂无语音记录，先对着手机或本地服务说几句话。</div>';
}
async function saveLabel(id, src, autoLearn) {
  const val = document.getElementById('txt-' + id).value.trim();
  if (!val) return;
  await fetch(`/v1/utterances/${id}/label`, {
    method: 'POST', headers: headers(),
    body: JSON.stringify({teacher_text: val, teacher_source: src, auto_learn: autoLearn})
  });
  await loadAll();
}
async function playAudio(id) {
  const button = document.getElementById('play-' + id);
  const player = document.getElementById('audio-' + id);
  const response = await fetch(`/v1/utterances/${id}/audio`, {headers: headers(), cache: 'no-store'});
  if (!response.ok) {
    button.textContent = '无法读取录音，请核对访问密钥';
    return;
  }
  const blob = await response.blob();
  if (!player.isConnected) return;
  player.src = URL.createObjectURL(blob);
  audioObjects.add(player.src);
  button.hidden = true;
  player.hidden = false;
  await player.play().catch(() => {});
}
async function markMatched(id) {
  const text = baselineById.get(id);
  await fetch(`/v1/utterances/${id}/label`, {
    method: 'POST', headers: headers(),
    body: JSON.stringify({teacher_text: text, teacher_source: 'human-ok', auto_learn: false})
  });
  await loadAll();
}
document.getElementById('statusFilter').addEventListener('change', loadAll);
loadAll();
</script>
</body>
</html>"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workbench_html_structure() {
        let html = corpus_workbench_html();
        assert!(html.starts_with("<!doctype html>"));
        assert!(html.ends_with("</html>"));
        assert!(html.contains("<title>LocalDictation 语音语料对照台（豆包 / 人工复核）</title>"));
        // The JS escaping helper and the empty-data fallback must survive.
        assert!(html.contains("function esc(s)"));
        assert!(html.contains("{'&':'&amp;','<':'&lt;','>':'&gt;','\"':'&quot;'}"));
        assert!(html.contains("暂无语音记录，先对着手机或本地服务说几句话。"));
        // Endpoints the Windows/Python server exposes.
        for endpoint in [
            "/v1/utterances?limit=200",
            "/v1/utterances/stats",
            "/lexicon-transfer",
        ] {
            assert!(html.contains(endpoint), "{endpoint}");
        }
    }

    #[test]
    fn workbench_html_matches_python_byte_for_byte() {
        // Differential corpus generated from CPython; skipped when absent.
        let path = std::env::var("LD_UTTERANCES_HTML")
            .unwrap_or_else(|_| "/tmp/ld-utt-html-expected.txt".to_string());
        let Ok(expected) = std::fs::read_to_string(&path) else {
            eprintln!("corpus {path} absent; structural test covers this build");
            return;
        };
        assert_eq!(
            corpus_workbench_html(),
            expected,
            "workbench HTML diverges from CPython output"
        );
    }
}
