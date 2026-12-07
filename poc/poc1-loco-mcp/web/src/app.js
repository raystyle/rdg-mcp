import './styles.css';
import { Marked } from 'marked';
window.marked = { Marked };

const PAL = ['#5d5f8d','#6d5f8d','#5f6d8d','#5f8d87','#8d5f6b','#6b8d5f','#8d7a5f','#5f7a8d','#7d5f8d','#5f8d6b'];
const KIND_LABEL = {pdf:'PDF', ebook:'电子书', text:'文档', html:'网页', image:'图片', unsupported:'—'};
let books = [], filter = 'all', sel = null;
let collections = [], tags = [];
let curCollection = null;          // 选中收藏夹 id（null=全部）
let activeTags = new Set();        // 标签选择器激活集（OR 过滤）
let entryTags = {};                // entry_id → [tag names]（过滤用）
let sortKey = null, sortDir = 'desc';
const sortVal = (b, k) => {
  if (k === 'title') return (disp(b) || '').toLowerCase();
  if (k === 'creator') return (firstC(b) || '').toLowerCase();
  if (k === 'pub_date') return b.pub_date || '';
  if (k === 'kind') return b.kind || '';
  if (k === 'chunks') return b.chunks || 0;
  if (k === 'id') return b.id || 0;
  return '';
};

/* 列头点击排序（Zotero itemTree 形：同列反复点切 asc/desc，箭头指示） */
document.querySelectorAll('thead th').forEach(th => th.onclick = () => {
  const k = th.dataset.key;
  if (sortKey === k) { sortDir = sortDir === 'asc' ? 'desc' : 'asc'; }
  else { sortKey = k; sortDir = 'asc'; }
  document.querySelectorAll('thead th').forEach(x => {
    x.classList.remove('sorted-asc', 'sorted-desc');
    const a = x.querySelector('.sort-arrow');
    if (a) a.textContent = '';
  });
  th.classList.add(sortDir === 'asc' ? 'sorted-asc' : 'sorted-desc');
  const arrow = th.querySelector('.sort-arrow');
  if (arrow) arrow.textContent = sortDir === 'asc' ? '▲' : '▼';
  render();
});
let rText = '', rPages = [], rPage = 0;
const CHARS_PER_PAGE = 3000;

const $ = id => document.getElementById(id);
const esc = s => { const d = document.createElement('i'); d.textContent = s ?? ''; return d.innerHTML; };
const h = s => { let x = 0; for (const c of s) x = (x*31 + c.charCodeAt(0))>>>0; return x; };
const disp = b => b.title || b.filename.replace(/\.(pdf|epub|mobi|azw3|txt|md|html?)$/i, '');
const creators = b => { try { return (b.creators ? JSON.parse(b.creators) : []).map(c=>c.name).join(', '); } catch { return ''; } };
const firstC = b => creators(b).split(',')[0] || '';

async function load() {
  const d = await (await fetch('/api/shelf')).json();
  books = d.books || [];
  // 封面可用面（PoC-23）：后端标记 has_cover 的走真封面，
  // 其余回落生成型（CSS 书形排版）
  for (const b of books)
    b._coverUrl = b.has_cover ? `/api/cover/${encodeURIComponent(b.filename)}` : null;
  $('stats').innerHTML = `<b>${books.length}</b> 条 · <b>${d.index_chunks ?? '—'}</b> 段`;
  const cnt = k => k==='all' ? books.length : books.filter(b=>b.kind===k).length;
  for (const k of ['all','pdf','ebook','text','html'])
    $('c-'+k).textContent = cnt(k) || '';
  await loadOrganize();
  render();
}

/* ===== 组织面（PoC-21：collections + tags） ===== */
async function loadOrganize() {
  const d = await (await fetch('/api/organize')).json();
  collections = d.collections || [];
  tags = d.tags || [];
  // entry_id → {collections: [cid], tags: [name]}（服务端聚合面）
  entryTags = d.entry_tags || {};
  for (const b of books) {
    const rel = entryTags[b.id] || {};
    b._cols = rel.collections || [];
    b._tags = rel.tags || [];
  }
  renderCollections();
  renderTags();
}
function collectionChildren(pid) {
  return collections.filter(c => c.parent_id === pid);
}
function renderCollections() {
  const host = $('collections');
  host.innerHTML = '';
  const build = (pid, depth) => {
    for (const c of collectionChildren(pid)) {
      const el = document.createElement('div');
      el.className = 'nav-item' + (curCollection === c.id ? ' on' : '');
      el.style.paddingLeft = (12 + depth * 16) + 'px';
      el.dataset.cid = c.id;
      el.draggable = false;
      el.innerHTML = `<span class="ni-icon">📁</span>${esc(c.name)} <span class="count">${c.count || ''}</span>`;
      el.onclick = () => { curCollection = curCollection === c.id ? null : c.id; renderCollections(); render(); };
      el.oncontextmenu = e => { e.preventDefault(); collectionMenu(c); };
      // 拖放：中栏行拖入收藏夹即指派（playlist 语义——本体不动）
      el.ondragover = e => { e.preventDefault(); el.classList.add('drag-over'); };
      el.ondragleave = () => el.classList.remove('drag-over');
      el.ondrop = async e => {
        e.preventDefault(); el.classList.remove('drag-over');
        const id = parseInt(e.dataTransfer.getData('text/entry-id'));
        if (isNaN(id)) return;
        await fetch(`/api/entries/${id}/organize`, {
          method: 'POST', headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ add_collections: [c.id] }),
        });
        await loadAll();
      };
      host.appendChild(el);
      build(c.id, depth + 1);
    }
  };
  build(null, 0);
}
function collectionMenu(c) {
  const name = prompt('重命名收藏夹（清空 = 删除）', c.name);
  if (name === null) return;
  if (name.trim() === '') {
    if (confirm(`删除收藏夹「${c.name}」？（条目本体不动）`)) {
      fetch(`/api/collections/${c.id}`, { method: 'DELETE' }).then(loadAll);
    }
  } else {
    fetch(`/api/collections/${c.id}`, {
      method: 'PATCH', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ name: name.trim() }),
    }).then(loadAll);
  }
}
$('new-collection').onclick = () => {
  const name = prompt('收藏夹名称');
  if (!name || !name.trim()) return;
  fetch('/api/collections', {
    method: 'POST', headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ name: name.trim() }),
  }).then(loadAll);
};
function renderTags() {
  const host = $('tag-list');
  host.innerHTML = '';
  for (const t of tags) {
    const el = document.createElement('div');
    el.className = 'tag-chip' + (activeTags.has(t.name) ? ' on' : '');
    el.innerHTML = `${esc(t.name)} <span class="count">${t.count || ''}</span>`;
    el.onclick = () => {
      if (activeTags.has(t.name)) activeTags.delete(t.name);
      else activeTags.add(t.name);
      renderTags(); render();
    };
    host.appendChild(el);
  }
}
async function loadAll() {
  await load();
}
function render() {
  let rows = (filter==='all' ? books : books.filter(b=>b.kind===filter));
  // 收藏夹过滤（playlist 语义：关系已随 fetchEntryRelations 挂 _cols）
  if (curCollection != null)
    rows = rows.filter(b => (b._cols || []).includes(curCollection));
  // 标签过滤（OR：任一命中）
  if (activeTags.size)
    rows = rows.filter(b => (b._tags || []).some(t => activeTags.has(t)));
  rows = rows.slice()
    .sort((a,b) => {
      if (!sortKey) return b.id - a.id;
      const av = sortVal(a, sortKey), bv = sortVal(b, sortKey);
      const cmp = av < bv ? -1 : av > bv ? 1 : 0;
      return sortDir === 'asc' ? cmp : -cmp;
    });
  $('empty').style.display = rows.length ? 'none':'block';
  const tb = $('tbody'); tb.innerHTML = '';
  for (const b of rows) {
    const tr = document.createElement('tr');
    tr.dataset.key = b.filename;
    tr.innerHTML = `
      <td class="title">${esc(disp(b))}</td>
      <td class="dim">${esc(firstC(b))}</td>
      <td class="dim">${esc(b.pub_date||'')}</td>
      <td><span class="kind-tag k-${b.kind}">${KIND_LABEL[b.kind]||b.kind}</span></td>
      <td class="dim">${b.chunks}</td>
      <td class="dim">${(b.created_at||'').slice(0,10)}</td>`;
    tr.onclick = () => select(b, tr);
    tr.draggable = true;
    tr.ondragstart = e => { e.dataTransfer.setData('text/entry-id', String(b.id)); e.dataTransfer.effectAllowed = 'copy'; };
    tb.appendChild(tr);
  }
  const cv = $('covers'); cv.innerHTML = '';
  for (const b of rows) {
    const el = document.createElement('div');
    el.className = 'book';
    const t = disp(b);
    // 生成型封面：书脊底色 + 标题竖排排版（全量生效，真封面图
    // 后端提取面挂账——PDF 渲染器/EPUB cover 解包）
    const pal = PAL[h(b.filename) % PAL.length];
    const author = firstC(b);
    const year = b.pub_date || '';
    el.innerHTML = `
      <div class="cover gen" style="--pal:${pal}">
        ${b._coverUrl
          ? `<img class="cover-img" src="${b._coverUrl}" alt="">`
          : `<div class="spine"></div>
             <div class="cover-inner">
               <div class="ct">${esc(t)}</div>
               <div class="ca">${esc(author)}${author && year ? ' · ' : ''}${esc(year)}</div>
             </div>
             <div class="cb">${KIND_LABEL[b.kind] || b.kind}</div>`}
      </div>
      <div class="t">${esc(t)}</div>
      <div class="m">${author ? esc(author) + ' · ' : ''}${b.chunks} 段</div>`;
    el.onclick = () => select(b, null);
    cv.appendChild(el);
  }
}
function select(b, tr) {
  sel = b;
  document.querySelectorAll('#tbody tr').forEach(x=>x.classList.remove('on'));
  if (tr) tr.classList.add('on');
  const c = creators(b);
  const kv = [
    ['作者', c], ['年份', b.pub_date], ['出版', b.publisher],
    ['DOI', b.doi ? `<a href="https://doi.org/${esc(b.doi)}" target="_blank">${esc(b.doi)}</a>` : null],
    ['来源', b.url ? `<a href="${esc(b.url)}" target="_blank">${esc(b.url)}</a>` : null],
    ['文件', b.filename], ['类型', KIND_LABEL[b.kind]||b.kind],
    ['段落', `${b.chunks} 段（已嵌入 ${b.embedded?'是':'否'}）`],
    ['S3 键', b.s3_key], ['入库', (b.created_at||'').replace('T',' ').slice(0,19)],
  ].filter(x=>x[1]);
  $('detail').innerHTML = `
    <div class="d-head">
      <div class="d-title">${esc(disp(b))}</div>
      <div class="d-sub">${esc(c)}${c && b.pub_date ? ' · ' : ''}${esc(b.pub_date||'')}</div>
      <div class="actions">
        <button class="primary" id="d-read">📖 阅读</button>
        <button id="d-cite">❝ 复制引用</button>
      </div>
    </div>
    ${b.abstract ? `<div class="section" id="sec-abs">
      <div class="sec-head" onclick="this.parentElement.classList.toggle('collapsed')">摘要</div>
      <div id="d-abstract">${esc(b.abstract)}</div></div>` : ''}
    <div class="section">
      <div class="sec-head" onclick="this.parentElement.classList.toggle('collapsed')">信息</div>
      <dl class="kv">${kv.map(([k,v])=>`<dt>${k}</dt><dd>${v}</dd>`).join('')}</dl>
    </div>
    <div class="section">
      <div class="sec-head" onclick="this.parentElement.classList.toggle('collapsed')">标签</div>
      <div class="d-tags">
        ${(b._tags || []).map(t => `<span class="tag-chip on" data-tag="${esc(t)}">${esc(t)} ✕</span>`).join('')}
        <button class="tag-add" id="d-tag-add">＋ 标签</button>
      </div>
    </div>
    <div class="section">
      <div class="sec-head" onclick="this.parentElement.classList.toggle('collapsed')">收藏夹</div>
      <div class="d-tags">
        ${(b._cols || []).map(cid => {
          const col = collections.find(x => x.id === cid);
          return col ? `<span class="tag-chip on col" data-cid="${cid}">📁 ${esc(col.name)} ✕</span>` : '';
        }).join('')}
        <button class="tag-add" id="d-col-add">＋ 收藏夹</button>
      </div>
    </div>
    <div class="section">
      <div class="sec-head" onclick="this.parentElement.classList.toggle('collapsed')">操作</div>
      <dl class="kv"><dt>检索</dt><dd><a href="#" id="d-search">在 MCP search_content 中查询此书</a></dd>
      <dt>资源</dt><dd><code>@rdg://doc/${esc(b.filename)}</code></dd></dl>
    </div>`;
  $('d-read').onclick = () => openReader(b);
  $('d-cite').onclick = () => navigator.clipboard?.writeText(`@rdg://doc/${b.filename}`);
  // 标签/收藏夹指派（PoC-21 组织面）
  $('d-tag-add').onclick = async () => {
    const name = prompt('标签名（逗号分隔可多个）');
    if (!name) return;
    const add = name.split(',').map(s => s.trim()).filter(Boolean);
    await fetch(`/api/entries/${b.id}/organize`, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ add_tags: add }),
    });
    await loadAll(); select(b, null);
  };
  document.querySelectorAll('.d-tags .tag-chip[data-tag]').forEach(el => {
    el.onclick = async () => {
      await fetch(`/api/entries/${b.id}/organize`, {
        method: 'POST', headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ remove_tags: [el.dataset.tag] }),
      });
      await loadAll(); select(b, null);
    };
  });
  $('d-col-add').onclick = async () => {
    const names = collections.map(c => `${c.id}. ${c.name}`).join('\n');
    const idStr = prompt(`收藏夹 id（可多个，逗号分隔）：\n${names || '（先新建收藏夹）'}`);
    if (!idStr) return;
    const ids = idStr.split(',').map(s => parseInt(s.trim())).filter(n => !isNaN(n));
    if (!ids.length) return;
    await fetch(`/api/entries/${b.id}/organize`, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ add_collections: ids }),
    });
    await loadAll(); select(b, null);
  };
  document.querySelectorAll('.d-tags .tag-chip[data-cid]').forEach(el => {
    el.onclick = async () => {
      await fetch(`/api/entries/${b.id}/organize`, {
        method: 'POST', headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ remove_collections: [parseInt(el.dataset.cid)] }),
      });
      await loadAll(); select(b, null);
    };
  });
}

/* 左栏过滤（阅读态点左栏 = 退出阅读回列表） */
function exitReader() {
  if (document.body.classList.contains('reading')) {
    document.body.classList.remove('reading');
    foliateTeardown();
  }
}
document.querySelectorAll('.nav-item[data-kind]').forEach(n => n.onclick = () => {
  exitReader();
  document.querySelectorAll('.nav-item').forEach(x=>x.classList.remove('on'));
  n.classList.add('on'); filter = n.dataset.kind; render();
});
$('vt-list').onclick = () => setView('list');
$('vt-cover').onclick = () => setView('cover');
function setView(v) {
  exitReader();
  document.body.classList.toggle('cover', v === 'cover');
  $('vt-cover').classList.toggle('on', v === 'cover');
  $('vt-list').classList.toggle('on', v !== 'cover');
  $('list').scrollTop = 0; // 视图切换回顶（前态滚动残留显空白/错位）
}

/* 顶栏检索 */
$('q').onkeydown = async e => {
  if (e.key !== 'Enter') return;
  const q = e.target.value.trim(); if (!q) return;
  const d = await (await fetch('/api/search', {method:'POST',
    headers:{'content-type':'application/json'},
    body: JSON.stringify({query:q, mode:'hybrid', top_k:10})})).json();
  const pop = $('hits-pop');
  $('hits-title').textContent = `「${q}」— ${d.count} 命中`;
  $('hits').innerHTML = '';
  for (const hit of d.hits || []) {
    const el = document.createElement('div');
    el.className = 'hit';
    el.innerHTML = `<div class="src">${esc(hit.id)} · ${(hit.score||0).toFixed(4)}</div>
      <div class="tx">${esc(hit.text.slice(0,240))}</div>`;
    $('hits').appendChild(el);
  }
  if (!d.count) $('hits').innerHTML = '<div style="color:var(--dim);font-size:12px;padding:8px">无命中</div>';
  pop.classList.add('open');
};
document.addEventListener('click', e => {
  if (!e.target.closest('#hits-pop') && !e.target.closest('#q'))
    $('hits-pop').classList.remove('open');
});

/* ===== 三列拖宽/折叠（Zotero 分栏形——CSS 变量驱动，localStorage 记忆） ===== */
function colState() {
  try { return JSON.parse(localStorage.getItem('rdg-cols') || '{}'); }
  catch { return {}; }
}
function applyCols() {
  const s = colState();
  document.body.style.setProperty('--col-left', (s.left || 240) + 'px');
  document.body.style.setProperty('--col-detail', (s.detail || 340) + 'px');
  document.body.classList.toggle('no-left', !!s.hideLeft);
  document.body.classList.toggle('no-detail', !!s.hideDetail);
}
function saveCols(patch) {
  localStorage.setItem('rdg-cols', JSON.stringify({ ...colState(), ...patch }));
  applyCols();
}
function dragCol(handle, which) {
  const onStart = e => {
    if (e.button !== 0) return;
    e.preventDefault();
    const body = document.body;
    body.classList.add('dragging'); handle.classList.add('on');
    const startX = e.clientX;
    const startW = which === 'left'
      ? document.getElementById('left').getBoundingClientRect().width
      : document.getElementById('detail').getBoundingClientRect().width;
    const onMove = ev => {
      const dx = which === 'left' ? ev.clientX - startX : startX - ev.clientX;
      const w = Math.max(140, Math.min(520, startW + dx));
      body.style.setProperty(which === 'left' ? '--col-left' : '--col-detail', w + 'px');
    };
    const onUp = () => {
      body.classList.remove('dragging'); handle.classList.remove('on');
      document.removeEventListener('mousemove', onMove);
      document.removeEventListener('mouseup', onUp);
      const w = Math.round(which === 'left'
        ? document.getElementById('left').getBoundingClientRect().width
        : document.getElementById('detail').getBoundingClientRect().width);
      saveCols(which === 'left' ? { left: w, hideLeft: false } : { detail: w, hideDetail: false });
    };
    document.addEventListener('mousemove', onMove);
    document.addEventListener('mouseup', onUp);
  };
  handle.addEventListener('mousedown', onStart);
  handle.addEventListener('dblclick', () =>
    saveCols(which === 'left' ? { hideLeft: !colState().hideLeft } : { hideDetail: !colState().hideDetail }));
}
dragCol(document.getElementById('h-left'), 'left');
dragCol(document.getElementById('h-detail'), 'detail');
applyCols();

/* ===== 阅读器（foliate-js 真排版 / PDF iframe 原生 / 纯文本分页） ===== */
const FOLIATE_EXTS = /\.(epub|mobi|azw3|fb2|cbz)$/i;
let foliateView = null;
let tocUI = null; // { element, setCurrentHref }——relocate 高亮当前章用

function setReaderMode(mode) {
  // data-mode 驱动三分派互斥（CSS 单一真源）
  document.getElementById('reader').dataset.mode = mode;
}
function foliateTeardown() {
  if (foliateView) {
    try { foliateView.close(); } catch {}
    foliateView.remove();
    foliateView = null;
  }
  $('r-foliate').innerHTML = '';
}
async function openReader(b) {
  $('r-title').textContent = disp(b);
  document.body.classList.add('reading');
  const body = $('r-body');
  const isPdf = /\.pdf$/i.test(b.filename);
  const isFoliate = FOLIATE_EXTS.test(b.filename);

  // PDF：浏览器原生 pdf.js 查看器（iframe）
  if (isPdf) {
    foliateTeardown();
    setReaderMode('pdf');
    $('r-iframe').src = `/api/raw/${encodeURIComponent(b.filename)}`;
    return;
  }
  // EPUB/MOBI/FB2/CBZ：foliate-js 真排版渲染
  if (isFoliate) {
    foliateTeardown();
    setReaderMode('foliate');
    const host = $('r-foliate');
    host.innerHTML = '<div style="color:var(--dim);font-style:italic;padding:40px">加载中…</div>';
    try {
      const { createTOCView } = await import(/* @vite-ignore */ '/foliate/ui/tree.js');
      await import(/* @vite-ignore */ '/foliate/view.js');
      // 阅读器骨架：TOC 侧栏 + foliate 视图
      host.innerHTML = `
        <div class="r-toc" id="r-toc"></div>
        <div class="r-main" id="r-main"></div>`;
      foliateView = document.createElement('foliate-view');
      foliateView.style.flex = '1';
      foliateView.style.minHeight = '0';
      $('r-main').appendChild(foliateView);
      await foliateView.open(`/api/raw/${encodeURIComponent(b.filename)}`);
      // 位置记忆：有锚点恢复，无锚点从正文起（open → init 判例）
      await foliateView.init({ lastLocation: b.last_location || undefined, showTextStart: !b.last_location });
      const tip = host.querySelector('div[style*="italic"]');
      if (tip) tip.remove();
      // TOC 侧栏（vendored foliate ui/tree.js——ARIA 树形 + goTo 跳章）
      const tocHost = $('r-toc');
      if (foliateView.book?.toc?.length) {
        // createTOCView 返回 { element, setCurrentHref }——挂 .element
        tocUI = createTOCView(foliateView.book.toc, href => {
          foliateView.goTo(href).then(() => tocHost.classList.remove('open'));
        });
        tocHost.replaceChildren(tocUI.element);
      } else {
        tocHost.textContent = '（无目录）';
      }
      if (!$('r-toc-btn'))
        $('r-bar').insertAdjacentHTML('beforeend',
          '<button id="r-toc-btn" title="目录">☰</button>');
      $('r-toc-btn').onclick = () => tocHost.classList.toggle('open');
      // ===== 划词标注（PoC-25：Zotero 形高亮——唯一必追平的人类交互面） =====
      const { Overlayer } = await import(/* @vite-ignore */ '/foliate/overlayer.js');
      const ANN_COLORS = { yellow: '#ffd54f', green: '#81c784', red: '#e57373' };
      // 高亮绘制回调（addAnnotation → draw-annotation 事件 → draw）
      foliateView.addEventListener('draw-annotation', ({ detail: { draw, annotation } }) => {
        draw(Overlayer.highlight, { color: ANN_COLORS[annotation.color] || ANN_COLORS.yellow });
      });
      // 既有标注重绘（open 时拉全量 + 节切换时重放该节——
      // addAnnotation 对未加载节静默跳过，create-overlay 兜）
      const annRes = await fetch(`/api/entries/${b.id}/annotations`);
      let savedAnns = [];
      if (annRes.ok) {
        savedAnns = (await annRes.json()).annotations || [];
        for (const a of savedAnns)
          foliateView.addAnnotation({ value: a.cfi, color: a.color });
      }
      foliateView.addEventListener('create-overlay', () => {
        for (const a of savedAnns)
          foliateView.addAnnotation({ value: a.cfi, color: a.color });
      });
      // 标注弹层（顶栏下浮条——v1 不做选区贴位）
      let annBar = null;
      const hideAnnBar = () => { if (annBar) { annBar.remove(); annBar = null; } };
      const showAnnBar = (mode, cfi, text) => {
        hideAnnBar();
        annBar = document.createElement('div');
        annBar.className = 'anno-bar';
        annBar.innerHTML = `
          <span class="anno-quote">${esc((text || '').slice(0, 80))}</span>
          ${['yellow', 'green', 'red'].map(c =>
            `<button class="anno-dot" data-c="${c}" style="background:${ANN_COLORS[c]}" title="${c}"></button>`).join('')}
          ${mode === 'edit' ? '<button class="anno-del" title="删除标注">✕</button>' : ''}
          <button class="anno-x">收起</button>`;
        $('reader').appendChild(annBar);
        for (const dot of annBar.querySelectorAll('.anno-dot'))
          dot.onclick = async () => {
            const color = dot.dataset.c;
            await fetch(`/api/entries/${b.id}/annotations`, {
              method: 'POST', headers: { 'content-type': 'application/json' },
              body: JSON.stringify({ cfi, text, color }),
            });
            foliateView.deleteAnnotation({ value: cfi });
            foliateView.addAnnotation({ value: cfi, color });
            hideAnnBar();
          };
        const del = annBar.querySelector('.anno-del');
        if (del)
          del.onclick = async () => {
            await fetch(`/api/entries/${b.id}/annotations?cfi=${encodeURIComponent(cfi)}`,
              { method: 'DELETE' });
            foliateView.deleteAnnotation({ value: cfi });
            hideAnnBar();
          };
        annBar.querySelector('.anno-x').onclick = hideAnnBar;
      };
      // 划词捕获：内容 doc pointerup → CFI → 新建弹层
      foliateView.addEventListener('load', ({ detail: { doc, index } }) => {
        doc.addEventListener('pointerup', () => {
          setTimeout(() => {
            const sel = doc.getSelection();
            if (!sel || sel.isCollapsed) return;
            const text = sel.toString();
            if (!text.trim()) return;
            try {
              const cfi = foliateView.getCFI(index, sel.getRangeAt(0));
              showAnnBar('new', cfi, text);
            } catch { /* 选区跨界等异常静默 */ }
          }, 10);
        });
      });
      // 点既有高亮 → 编辑弹层（改色/删）
      foliateView.addEventListener('show-annotation', ({ detail: { value: cfi } }) => {
        showAnnBar('edit', cfi, '');
      });
      document.addEventListener('click', e => {
        if (annBar && !annBar.contains(e.target)) hideAnnBar();
      });
      // 位置记忆：relocate 防抖存 CFI
      let locTimer = null;
      foliateView.addEventListener('relocate', e => {
        const { section, size, cfi } = e.detail || {};
        if (size) $('pg-info').textContent = `${Math.round(section.current / size * 100)}%`;
        if (e.detail?.tocItem?.href && tocUI?.setCurrentHref) tocUI.setCurrentHref(e.detail.tocItem.href);
        if (cfi && b.id) {
          clearTimeout(locTimer);
          locTimer = setTimeout(() => {
            fetch(`/api/entries/${b.id}/location`, {
              method: 'PUT', headers: { 'content-type': 'application/json' },
              body: JSON.stringify({ location: cfi }),
            }).catch(() => {});
          }, 800);
        }
      });
    } catch (err) {
      host.innerHTML = `<div style="color:var(--dim);padding:40px">渲染失败：${esc(String(err))}</div>`;
    }
    return;
  }
  // markdown / 纯文本：字符分页（.md 及 anydoc 提取态走 marked 排版）
  foliateTeardown();
  setReaderMode('text');
  $('r-iframe').src = 'about:blank';
  body.className = 'loading'; body.textContent = '加载中…';
  const r = await fetch(`/api/read/${encodeURIComponent(b.filename)}`);
  if (!r.ok) {
    body.className = 'plain';
    body.textContent = `读取失败（${r.status}）——此资料无文本层，用检索面查询内容`;
    rPages = []; rPage = 0; updPager(); return;
  }
  rText = await r.text();
  if (window.marked && (MD_EXTS.test(b.filename) || looksMarkdown(rText))) {
    // markdown 全文排版（块级语法不被分页腰斩）；分页器隐藏
    rPages = []; rPage = 0; updPager(); $('r-pager').style.display = 'none';
    renderMd(rText);
  } else {
    // 纯文本：字符分页
    $('r-pager').style.display = '';
    rPages = [];
    for (let i = 0; i < rText.length; i += CHARS_PER_PAGE)
      rPages.push(rText.slice(i, i + CHARS_PER_PAGE));
    rPage = 0;
    renderPage();
    updPager();
  }
  body.scrollTop = 0;
}
/* markdown 排版面（.md 与 anydoc 提取的 docx/odt/rtf——GFM 直渲） */
const MD_EXTS = /\.(md|markdown|docx|odt|rtf)$/i;
let mdRenderer = null;

/* 内容嗅探：无扩展名/llms.txt 形文档按开头 2K 判 markdown 语法密度 */
function looksMarkdown(text) {
  const head = text.slice(0, 2048);
  let score = 0;
  if (/^#{1,6}\s+\S/m.test(head)) score++;
  if (/^[-*+]\s+\S/m.test(head)) score++;
  if (/\[[^\]]+\]\([^)]+\)/.test(head)) score++;
  if (/^```/m.test(head)) score++;
  if (/^\|.*\|/m.test(head)) score++;
  return score >= 2;
}

function renderMd(text) {
  const body = $('r-body');
  if (!mdRenderer) mdRenderer = new window.marked.Marked({ gfm: true, breaks: false });
  const clean = sanitizeLite(mdRenderer.parse(text) || '');
  body.className = '';
  body.innerHTML = clean || '（空文档）';
}

/* 轻量消毒：marked 不消毒，采集文档不可信——剥脚本/事件/危险协议 */
function sanitizeLite(html) {
  const box = document.createElement('div');
  box.innerHTML = html;
  for (const el of [...box.querySelectorAll('script,iframe,object,embed,link,meta')]) el.remove();
  for (const el of box.querySelectorAll('*')) {
    for (const attr of [...el.attributes]) {
      const n = attr.name.toLowerCase(), v = (attr.value || '').trim().toLowerCase();
      if (n.startsWith('on') || v.startsWith('javascript:') || v.startsWith('data:text/html'))
        el.removeAttribute(attr.name);
    }
  }
  for (const a of box.querySelectorAll('a[href]')) a.target = '_blank';
  return box.innerHTML;
}

function renderPage() {
  const body = $('r-body');
  body.className = 'plain';
  body.textContent = rPages[rPage] || '（空文档）';
}

function updPager() {
  $('pg-info').textContent = `${rPage+1} / ${Math.max(rPages.length,1)}`;
  $('pg-prev').disabled = rPage <= 0;
  $('pg-next').disabled = rPage >= rPages.length - 1;
}
$('pg-prev').onclick = () => {
  // foliate 态：renderer 翻页；文本态：字符分页
  if (foliateView?.renderer) { foliateView.renderer.prev(); return; }
  if (rPage>0) { rPage--; renderPage(); updPager(); }
};
$('pg-next').onclick = () => {
  if (foliateView?.renderer) { foliateView.renderer.next(); return; }
  if (rPage<rPages.length-1) { rPage++; renderPage(); updPager(); }
};
$('r-back').onclick = exitReader;
$('r-copy').onclick = () => navigator.clipboard?.writeText(`@rdg://doc/${sel?.filename||''}`);
document.addEventListener('keydown', e => {
  if (!document.body.classList.contains('reading')) return;
  if (e.key === 'Escape') exitReader();
  if (e.key === 'ArrowLeft' || e.key === 'PageUp') $('pg-prev').click();
  if (e.key === 'ArrowRight' || e.key === 'PageDown') $('pg-next').click();
});
load().then(() => {
  /* URL hash 直开（#read=文件名——深链/截图验证/分享） */
  const m = location.hash.match(/^#read=([^&]+)/);
  if (m) {
    const fn = decodeURIComponent(m[1]);
    const b = books.find(x => x.filename === fn);
    if (b) openReader(b).then(() => {
      // 深链验证形：#read=xxx&toc 自动开目录（servo 截图/验收入口）
      if (location.hash.includes('&toc'))
        document.getElementById('r-toc')?.classList.add('open');
    });
  }
  else if (location.hash === '#view=cover') setView('cover');
});
