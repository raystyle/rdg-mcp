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
/* ===== P2 列表编辑面（PoC-26）===== */
let multiSel = new Set();          // 多选集（entry id）
let lastClickId = null;            // shift 范围锚
let editingCell = null;            // 行内编辑态 { id, field, input }
let viewRows = [];                 // 当前渲染行（键盘导航/shift 范围用）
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
  viewRows = rows;
  $('empty').style.display = rows.length ? 'none':'block';
  const tb = $('tbody'); tb.innerHTML = '';
  for (const b of rows) {
    const tr = document.createElement('tr');
    tr.dataset.key = b.filename;
    tr.dataset.eid = b.id;
    if (multiSel.has(b.id)) tr.classList.add('multi');
    tr.innerHTML = `
      <td class="title" data-field="title" data-eid="${b.id}">${esc(disp(b))}</td>
      <td class="dim" data-field="creator" data-eid="${b.id}">${esc(firstC(b))}</td>
      <td class="dim" data-field="pub_date" data-eid="${b.id}">${esc(b.pub_date||'')}</td>
      <td><span class="kind-tag k-${b.kind}">${KIND_LABEL[b.kind]||b.kind}</span></td>
      <td class="dim">${b.chunks}</td>
      <td class="dim">${(b.created_at||'').slice(0,10)}</td>`;
    tr.onclick = e => {
      if (e.shiftKey && lastClickId != null) {
        // shift 范围选（锚行 → 当前行）
        const ids = viewRows.map(x => x.id);
        const i0 = ids.indexOf(lastClickId), i1 = ids.indexOf(b.id);
        if (i0 >= 0 && i1 >= 0) {
          for (const id of ids.slice(Math.min(i0,i1), Math.max(i0,i1)+1)) multiSel.add(id);
          syncBatchBar();
        }
      } else if (e.ctrlKey || e.metaKey) {
        // ctrl/cmd 单切换（多选集）
        multiSel.has(b.id) ? multiSel.delete(b.id) : multiSel.add(b.id);
        lastClickId = b.id;
        syncBatchBar();
      } else {
        // 普通点击：清多选，单选（既有序）
        multiSel.clear();
        document.querySelectorAll('#tbody tr.multi').forEach(x => x.classList.remove('multi'));
        syncBatchBar();
        select(b, tr);
      }
    };
    tr.draggable = true;
    tr.ondragstart = e => { e.dataTransfer.setData('text/entry-id', String(b.id)); e.dataTransfer.effectAllowed = 'copy'; };
    // 行内编辑：可编辑单元格双击进编辑态
    for (const td of tr.querySelectorAll('td[data-field]')) {
      td.ondblclick = e => {
        e.stopPropagation();
        startCellEdit(parseInt(td.dataset.eid), td.dataset.field, td);
      };
    }
    tb.appendChild(tr);
  }
  applyColVis();
  syncBatchBar();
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

/* ===== P2 列表编辑面（PoC-26）===== */

/* 行内编辑：双击 title/creator/pub_date 单元格 → input → Enter 提交 */
function startCellEdit(id, field, td) {
  if (editingCell) commitCellEdit(true);
  const book = books.find(x => x.id === id);
  if (!book) return;
  const raw = field === 'title' ? (book.title ?? disp(book))
    : field === 'creator' ? creators(book)
    : (book.pub_date || '');
  const input = document.createElement('input');
  input.className = 'cell-edit';
  input.value = raw;
  td.textContent = '';
  td.appendChild(input);
  input.focus();
  input.select();
  editingCell = { id, field, input, td };
  input.onkeydown = e => {
    e.stopPropagation();
    if (e.key === 'Enter') commitCellEdit(true);
    if (e.key === 'Escape') commitCellEdit(false);
  };
  input.onblur = () => { if (editingCell?.input === input) commitCellEdit(true); };
}
async function commitCellEdit(save) {
  const ec = editingCell;
  if (!ec) return;
  editingCell = null;
  const { id, field, input, td } = ec;
  const val = input.value.trim();
  input.remove();
  if (!save) { render(); return; }
  const book = books.find(x => x.id === id);
  const patch = {};
  if (field === 'title') patch.title = val;
  else if (field === 'creator') {
    // 作者 → creators JSON 数组（Zotero 形：逗号分隔转数组）
    patch.creators = val ? JSON.stringify(val.split(/[,;，]/).map(s => s.trim()).filter(Boolean).map(name => ({ name }))) : '';
  } else if (field === 'pub_date') patch.pub_date = val;
  try {
    const r = await fetch(`/api/entries/${id}`, {
      method: 'PATCH', headers: { 'content-type': 'application/json' },
      body: JSON.stringify(patch),
    });
    if (!r.ok) throw new Error(`HTTP ${r.status}`);
    await load();
    if (sel && sel.id === id) select(books.find(x => x.id === id) || sel, null);
  } catch (err) {
    alert(`保存失败：${err}`);
    render();
  }
}

/* 批量操作条：多选集激活时浮出（行 .multi 类同步——ctrl 点击
   不走 render，类须在此同步） */
function syncBatchBar() {
  for (const tr of document.querySelectorAll('#tbody tr')) {
    const id = parseInt(tr.dataset.eid);
    tr.classList.toggle('multi', multiSel.has(id));
  }
  let bar = $('batch-bar');
  if (!multiSel.size) {
    if (bar) bar.remove();
    document.body.classList.remove('batching');
    return;
  }
  if (!bar) {
    bar = document.createElement('div');
    bar.id = 'batch-bar';
    bar.innerHTML = `
      <span class="b-count"></span>
      <input class="b-tag" placeholder="标签（逗号分隔）">
      <select class="b-col"><option value="">移入收藏夹…</option></select>
      <button class="b-tag-go">打标</button>
      <button class="b-col-go">归类</button>
      <button class="b-del danger">🗑 删除</button>
      <button class="b-x">✕</button>`;
    $('list').prepend(bar);
    bar.querySelector('.b-tag-go').onclick = async () => {
      const raw = bar.querySelector('.b-tag').value.trim();
      if (!raw) return;
      const add = raw.split(/[,;，]/).map(s => s.trim()).filter(Boolean);
      await batchRun({ add_tags: add });
    };
    bar.querySelector('.b-col-go').onclick = async () => {
      const cid = parseInt(bar.querySelector('.b-col').value);
      if (isNaN(cid)) return;
      await batchRun({ add_collections: [cid] });
    };
    bar.querySelector('.b-del').onclick = async () => {
      const n = multiSel.size;
      if (!confirm(`删除 ${n} 条资料？（索引 + 条目删除，S3 留档保留）`)) return;
      await batchRun({ delete: true });
    };
    bar.querySelector('.b-x').onclick = () => { multiSel.clear(); syncBatchBar(); render(); };
  }
  bar.querySelector('.b-count').textContent = `已选 ${multiSel.size} 项`;
  const selEl = bar.querySelector('.b-col');
  selEl.innerHTML = '<option value="">移入收藏夹…</option>' +
    collections.map(c => `<option value="${c.id}">${esc(c.name)}</option>`).join('');
  document.body.classList.add('batching');
}
async function batchRun(body) {
  const ids = [...multiSel];
  try {
    const r = await fetch('/api/entries/batch', {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ ids, ...body }),
    });
    const d = await r.json();
    if (!r.ok || (d.failures && d.failures.length)) {
      alert(`部分失败：\n${(d.failures||[]).join('\n')}`);
    }
    multiSel.clear();
    await load();
    if (sel && !books.find(x => x.id === sel.id)) { sel = null; $('detail').innerHTML = '<div class="placeholder">选择一条资料查看详情</div>'; }
    else if (sel) select(books.find(x => x.id === sel.id), null);
    syncBatchBar();
  } catch (err) {
    alert(`批量操作失败：${err}`);
  }
}

/* 键盘导航：列表态 ↑↓ 移动、Enter 进详情/阅读、Del 删、空格多选 */
document.addEventListener('keydown', e => {
  if (document.body.classList.contains('reading')) return; // 阅读态已有翻页键
  if (editingCell || e.target.tagName === 'INPUT' || e.target.tagName === 'SELECT'
    || e.target.tagName === 'TEXTAREA' || e.target.tagName === 'A' || e.target.tagName === 'BUTTON') return;
  if (!viewRows.length) return;
  const curIdx = viewRows.findIndex(b => b.id === sel?.id);
  if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
    e.preventDefault();
    const delta = e.key === 'ArrowDown' ? 1 : -1;
    const idx = Math.max(0, Math.min(viewRows.length - 1, (curIdx < 0 ? 0 : curIdx) + delta));
    const b = viewRows[idx];
    const tr = document.querySelector(`#tbody tr[data-eid="${b.id}"]`);
    select(b, tr);
    tr?.scrollIntoView({ block: 'nearest' });
  } else if (e.key === 'Enter' && sel) {
    openReader(sel);
  } else if ((e.key === 'Delete' || e.key === 'Backspace') && sel) {
    if (!confirm(`删除「${disp(sel)}」？（索引 + 条目删除，S3 留档保留）`)) return;
    batchRun({ delete: true, ids: [sel.id] }).then(() => { sel = null; });
  } else if (e.key === ' ' && sel) {
    e.preventDefault();
    multiSel.has(sel.id) ? multiSel.delete(sel.id) : multiSel.add(sel.id);
    syncBatchBar();
    const tr = document.querySelector(`#tbody tr[data-eid="${sel.id}"]`);
    tr?.classList.toggle('multi', multiSel.has(sel.id));
  }
});

/* 列显隐：列头右键面板（localStorage 记忆） */
const COL_FIELDS = [
  { key: 'title', label: '标题' }, { key: 'creator', label: '作者' },
  { key: 'pub_date', label: '年份' }, { key: 'kind', label: '类型' },
  { key: 'chunks', label: '段落' }, { key: 'id', label: '入库' },
];
function colVis() {
  try { return { ...{ title: true, creator: true, pub_date: true, kind: true, chunks: true, id: true }, ...JSON.parse(localStorage.getItem('rdg-colvis') || '{}') }; }
  catch { return { title: true, creator: true, pub_date: true, kind: true, chunks: true, id: true }; }
}
function applyColVis() {
  const vis = colVis();
  for (const th of document.querySelectorAll('thead th[data-key]')) {
    th.style.display = vis[th.dataset.key] === false ? 'none' : '';
  }
  for (const tr of document.querySelectorAll('#tbody tr')) {
    // 与 thead 列序对齐：td 顺序固定同 thead
    const tds = tr.querySelectorAll('td');
    COL_FIELDS.forEach((c, i) => { if (tds[i]) tds[i].style.display = vis[c.key] === false ? 'none' : ''; });
  }
}
document.querySelectorAll('thead th[data-key]').forEach(th => {
  th.oncontextmenu = e => {
    e.preventDefault();
    let panel = document.getElementById('colvis-panel');
    if (panel) { panel.remove(); return; }
    panel = document.createElement('div');
    panel.id = 'colvis-panel';
    const vis = colVis();
    panel.innerHTML = COL_FIELDS.map(c =>
      `<label><input type="checkbox" data-k="${c.key}" ${vis[c.key] !== false ? 'checked' : ''}> ${c.label}</label>`).join('');
    document.body.appendChild(panel);
    const rect = th.getBoundingClientRect();
    panel.style.left = Math.min(rect.left, window.innerWidth - 180) + 'px';
    panel.style.top = rect.bottom + 4 + 'px';
    for (const cb of panel.querySelectorAll('input')) {
      cb.onchange = () => {
        const v = colVis();
        v[cb.dataset.k] = cb.checked;
        localStorage.setItem('rdg-colvis', JSON.stringify(v));
        applyColVis();
      };
    }
    setTimeout(() => document.addEventListener('click', function h(ev) {
      if (!panel.contains(ev.target)) { panel.remove(); document.removeEventListener('click', h); }
    }), 0);
  };
});
applyColVis();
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
  pinBodyGrid();
}

/* servo 系引擎判例：body 加/切 class 触发样式重算 bug——computed
   display 从 grid 翻成 flex（无任何规则指使），三栏布局炸成流式。
   inline 断言 display:grid 兜底（真浏览器幂等无害）。 */
function pinBodyGrid() {
  document.body.style.display = 'grid';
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
  pinBodyGrid();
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

  // PDF（PoC-31）：foliate-js PDF 渲染器（pdf.js 内核）——划词
  // 标注/位置记忆/TOC 与 EPUB 同一套 API（getCFI fake CFI 兜底）
  if (isPdf || isFoliate) {
    foliateTeardown();
    setReaderMode('foliate');
    const host = $('r-foliate');
    host.innerHTML = '<div class="r-loading" id="r-loading"><span class="r-loading-bar"></span>加载中…</div>';
    try {
      const [{ createTOCView }, { Overlayer }] = await Promise.all([
        import(/* @vite-ignore */ '/foliate/ui/tree.js'),
        import(/* @vite-ignore */ '/foliate/overlayer.js'),
      ]);
      await import(/* @vite-ignore */ '/foliate/view.js');
      // 阅读器骨架：TOC 侧栏 + foliate 视图
      host.innerHTML = `
        <div class="r-toc" id="r-toc"></div>
        <div class="r-main" id="r-main"></div>`;
      foliateView = document.createElement('foliate-view');
      foliateView.style.flex = '1';
      foliateView.style.minHeight = '0';
      $('r-main').appendChild(foliateView);
      // ===== 划词标注（PoC-25/31：Zotero 形高亮）=====
      // 判例：load/relocate/draw-annotation 监听必须在 open() 之前注册
      // ——init 触发首页渲染，首页 load 事件先于 await 后的注册发完，
      // 首页划词无反应的根因（PoC-31 修）
      const ANN_COLORS = { yellow: '#ffd54f', green: '#81c784', red: '#e57373' };
      const isPdfBook = isPdf;
      // PDF（fxl）判例：fake-CFI range 解析在 PDF iframe DOM 上不稳
      // （epubcfi partsToNode 对 head/style 节点结构的 destructure 炸）——
      // 绘制路径绕 CFI：当前页选区直接画（绘制回调面），锚点落库用页级
      // CFI + 引文文本（重开时跳到页，不重绘高亮——v1 语义）
      const drawRangeNow = (range, color) => {
        try {
          const c = foliateView.renderer.getContents().find(x => x.overlayer);
          c?.overlayer?.add?.(String(Math.random()), range,
            Overlayer.highlight, { color: ANN_COLORS[color] || ANN_COLORS.yellow });
        } catch { /* 绘制失败不阻塞保存 */ }
      };
      const cfiForSave = (index, range) => {
        if (!isPdfBook) return foliateView.getCFI(index, range);
        // PDF：页级锚（跳转用）+ range 引文已由调用方存 text
        try { return foliateView.getCFI(index, null); }
        catch { return `epubcfi(/6/${(index + 1) * 2})`; }
      };
      // 高亮绘制回调（addAnnotation → draw-annotation 事件 → draw）
      foliateView.addEventListener('draw-annotation', ({ detail: { draw, annotation } }) => {
        draw(Overlayer.highlight, { color: ANN_COLORS[annotation.color] || ANN_COLORS.yellow });
      });
      // 标注弹层（顶栏下浮条——v1 不做选区贴位）
      let annBar = null;
      const hideAnnBar = () => { if (annBar) { annBar.remove(); annBar = null; } };
      let lastSelRange = null; // 划词的当前选区 range（PDF 选色直绘用）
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
            if (isPdfBook && lastSelRange) {
              drawRangeNow(lastSelRange, color);
              lastSelRange = null;
            } else {
              foliateView.deleteAnnotation({ value: cfi });
              foliateView.addAnnotation({ value: cfi, color });
            }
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
      // 划词捕获：内容 doc pointerup → CFI → 新建弹层。
      // 双事件兜底（pointerup + selectionchange 终态）——部分引擎
      // textLayer 上 pointerup 后选区尚未终态（isCollapsed 误真），
      // selectionchange 在选区真终态后再补一次触发
      const tryAnnotate = (doc, index) => {
        const sel = doc.getSelection();
        if (!sel || sel.isCollapsed) return false;
        const text = sel.toString();
        if (!text.trim()) return false;
        const range = sel.getRangeAt(0);
        let cfi;
        try {
          cfi = isPdfBook ? cfiForSave(index, range) : foliateView.getCFI(index, range);
        } catch { return false; /* 选区跨界等异常静默 */ }
        if (isPdfBook) lastSelRange = range; // 选色后直绘
        showAnnBar('new', cfi, text);
        return true;
      };
      foliateView.addEventListener('load', ({ detail: { doc, index } }) => {
        doc.addEventListener('pointerup', () => {
          setTimeout(() => tryAnnotate(doc, index), 10);
        });
        // 兜底：选区终态晚于 pointerup 的引擎
        let selTimer = null;
        doc.addEventListener('selectionchange', () => {
          clearTimeout(selTimer);
          selTimer = setTimeout(() => {
            if (annBar) return; // 已展示不重复弹
            tryAnnotate(doc, index);
          }, 250);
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
        const { section, size, cfi, tocItem } = e.detail || {};
        // 页级进度：当前页/总页（fxl 每页一 section；EPUB 显示章进度）
        if (size && section)
          $('pg-info').textContent = isPdfBook
            ? `第 ${section.current + 1} / ${size} 页`
            : `${Math.round(section.current / size * 100)}%`;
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
      // ===== open：监听器全前置后开书（判例：load 事件先于注册即丢）=====
      await foliateView.open(`/api/raw/${encodeURIComponent(b.filename)}`);
      // 既有标注拉取（EPUB 走 addAnnotation 重绘链；PDF v1 不重绘）
      const annRes = await fetch(`/api/entries/${b.id}/annotations`);
      let savedAnns = [];
      if (annRes.ok) {
        savedAnns = (await annRes.json()).annotations || [];
        if (!isPdfBook)
          for (const a of savedAnns)
            foliateView.addAnnotation({ value: a.cfi, color: a.color });
      }
      if (!isPdfBook)
        foliateView.addEventListener('create-overlay', () => {
          for (const a of savedAnns)
            foliateView.addAnnotation({ value: a.cfi, color: a.color });
        });
      // 位置记忆：有锚点恢复，无锚点从正文起（open → init 判例）
      await foliateView.init({ lastLocation: b.last_location || undefined, showTextStart: !b.last_location });
      const tip = host.querySelector('#r-loading');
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
