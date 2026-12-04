(function () {
  'use strict';
  const config = document.querySelector('[data-td-mermaid-config]');
  if (!config || !window.OinkDiagrams) return;
  const asset = JSON.parse(config.textContent);
  const params = {{ with .Site.Params.mermaid }}{{ . | jsonify | safeJS }}{{ else }}{}{{ end }};
  let enginePromise;
  let sequence = 0;
  function engine() {
    if (!enginePromise) enginePromise = new Promise((resolve, reject) => {
      const script = document.createElement('script');
      script.src = asset.src;
      if (asset.integrity) { script.integrity = asset.integrity; script.crossOrigin = 'anonymous'; }
      const timer = setTimeout(() => { script.remove(); reject(new Error('Mermaid loading timed out')); }, 60000);
      script.onload = () => {
        clearTimeout(timer);
        window.mermaid ? resolve(window.mermaid) : reject(new Error('Mermaid did not initialize'));
      };
      script.onerror = () => { clearTimeout(timer); reject(new Error('Mermaid could not be loaded')); };
      document.head.append(script);
    });
    return enginePromise;
  }
  function norm(defaults, input) {
    const result = {};
    const lowerMap = {};
    for (const [k, v] of Object.entries(input || {})) lowerMap[k.toLowerCase()] = [k, v];
    for (const key of Object.keys(defaults)) {
      const entry = lowerMap[key.toLowerCase()];
      if (!entry) continue;
      const val = entry[1];
      if (key === 'themeVariables' && val && typeof val === 'object' && !Array.isArray(val)) {
        result[key] = { ...val };
      } else if (
        defaults[key] && typeof defaults[key] === 'object' && !Array.isArray(defaults[key]) &&
        val && typeof val === 'object' && !Array.isArray(val)
      ) {
        result[key] = norm(defaults[key], val);
      } else {
        result[key] = val;
      }
    }
    return result;
  }
  async function render(source, dark) {
    const api = await engine();
    const settings = norm(api.mermaidAPI?.defaultConfig || {}, params);
    settings.layout ??= 'dagre';
    settings.theme ??= 'default';
    settings.look ??= 'classic';
    settings.startOnLoad = false;
    if (dark) {
      settings.theme = 'dark';
      settings.themeVariables = Object.assign({ edgeLabelBackground: '#404040' }, settings.themeVariables || {});
    }
    api.initialize(settings);
    const id = 'td-mermaid-' + (++sequence);
    try {
      const output = await api.render(id, source);
      const container = document.createElement('div');
      container.innerHTML = output.svg;
      const svg = container.querySelector('svg');
      if (!svg) throw new Error('Mermaid returned no SVG');
      const box = svg.viewBox.baseVal;
      return { node: svg, svg: output.svg, width: box.width || parseFloat(svg.getAttribute('width')) || 640,
        height: box.height || parseFloat(svg.getAttribute('height')) || 480, bind: output.bindFunctions };
    } finally {
      document.getElementById('d' + id)?.remove();
    }
  }
  const blocks = document.querySelectorAll('.td-diagram--mermaid');
  if (blocks.length) engine().catch(() => {});
  blocks.forEach(block => {
    const source = JSON.parse(block.querySelector('[data-td-diagram-source]').textContent);
    window.OinkDiagrams.register({ kind: 'mermaid', block, source, render,
      stage: block.querySelector('[data-td-diagram-stage]'), pre: block.querySelector('pre') });
    const details = block.querySelector('details.td-diagram__source');
    if (details) details.open = false;
    const status = block.querySelector('.td-diagram__status');
    if (status && !block.dataset.tdDiagramRendered) {
      status.textContent = '正在加载并绘制流程图…';
      const clearStatus = new MutationObserver(() => {
        if (block.getAttribute('data-td-diagram-state') === 'rendered') {
          status.textContent = '';
          clearStatus.disconnect();
        }
      });
      clearStatus.observe(block, { attributes: true, attributeFilter: ['data-td-diagram-state'] });
    }
  });
})();
