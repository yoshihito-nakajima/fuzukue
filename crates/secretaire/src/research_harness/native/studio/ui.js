'use strict';
// The capability stays in this tab's memory. No cookies or local storage.
const token = location.hash.slice(1);
history.replaceState(null, '', '/');
const $ = id => document.getElementById(id);
const page = $('page'), source = $('source'), picker = $('item');
let project, card, header, saved, ending, reviewed, timer, point, slide, pending = false;
const writing = () => project?.family === 'writing';
const dirty = () => writing() && !!card && source.value !== saved;
const hasNote = () => !!($('text').value || $('quote').value || point);

function state(message, error = false) {
  $('state').dataset.error = String(error);
  $('state').textContent = message;
}
function options(select, values) {
  select.replaceChildren(...values.map(value => new Option(value || 'スライド全体', value)));
}
function controls() {
  for (const id of ['item','reload','preview','add','target','text','quote','selection']) $(id).disabled = pending;
  $('previous').disabled = pending || picker.selectedIndex <= 0;
  $('next').disabled = pending || picker.selectedIndex === picker.length - 1;
  $('save').disabled = pending || !dirty() || source.value !== reviewed;
  $('add').disabled = pending || dirty() || !$('text').value.trim();
  $('showNotes').disabled = pending || dirty();
}
async function api(payload) {
  const response = await fetch('/api', {
    method:'POST', cache:'no-store', credentials:'omit', redirect:'error',
    headers:{'Content-Type':'application/json','X-Fuzukue-Session':token},
    body:JSON.stringify(payload)
  });
  if (response.status === 403) throw Error('ターミナルに表示された URL を新しいタブで開いてください。');
  if (response.status === 413) throw Error('送信サイズの上限は 2 MiB です。');
  const value = await response.json();
  if (!response.ok) throw Error(value.error || '処理できませんでした。');
  return value;
}
async function task(work, editing = false) {
  if (pending) return;
  clearTimeout(timer);
  pending = true;
  source.readOnly = !editing;
  controls();
  try { await work(); }
  catch (error) { state(error.message, true); }
  finally { pending = false; source.readOnly = false; controls(); }
}
function revision(hash) { $('revision').textContent = '版 ' + hash.slice(0, 12); }
function position(xy) {
  point = xy;
  $('coordinates').hidden = !point;
  $('position').textContent = point ? '画像内の位置 ' + point.map(n => (100*n).toFixed(1)+'%').join(' / ') : '';
}
function clearNote() {
  $('quote').value = $('text').value = '';
  position(null);
}
function selectSlide(id, scroll = true) {
  const frame = project.frames.find(f => f.id === id);
  if (!frame) return;
  slide = id;
  picker.value = id;
  options($('target'), ['', ...frame.targets]);
  revision(frame.version);
  $('counter').textContent = (picker.selectedIndex+1)+' / '+picker.length;
  $('noteHint').textContent = id + ' のコメント。画像をクリックすると位置を記録できます。';
  if (scroll) page.contentDocument?.getElementById(id)?.scrollIntoView({block:'start'});
  controls();
}
function selectFromFrame(element) {
  const article = element.closest('article');
  if (!article || !project.frames.some(f => f.id === article.id)) return false;
  if (picker.value !== article.id && hasNote()) {
    state('下書きのコメントを保存するか、入力を消してから移動してください。',true);
    return false;
  }
  if (picker.value !== article.id) selectSlide(article.id, false);
  return true;
}
page.addEventListener('load', () => {
  const doc = page.contentDocument;
  if (!doc || !project) return;
  if (!writing()) selectSlide(picker.value);
  doc.addEventListener('click', event => {
    const link = event.target.closest('a');
    if (link) {
      event.preventDefault();
      const href = link.getAttribute('href');
      if (!href?.startsWith('#')) return;
      const target = doc.getElementById(href.slice(1));
      if (target && !writing() && selectFromFrame(target)) target.scrollIntoView();
      else if (writing() && project.ids.includes(href.slice(1))) move(href.slice(1));
      return;
    }
    if (pending || writing() || !selectFromFrame(event.target)) return;
    if (event.target.tagName === 'IMG') {
      const rect = event.target.getBoundingClientRect();
      if (rect.width && rect.height) position([(event.clientX-rect.left)/rect.width,(event.clientY-rect.top)/rect.height]);
    }
  });
});

function showReport(result) {
  const change = result.change;
  $('diff').hidden = !change;
  $('before').textContent = change?.before || '';
  $('after').textContent = change?.after || '';
  $('summary').textContent = change ? change.line + ' 行目からの変更を比較' : '';
  const affected = [...result.affected_facts, ...result.affected_prose];
  $('diagnostics').textContent = [
    ...result.diagnostics.errors, ...result.diagnostics.warnings,
    change && affected.length ? '影響するカード　'+affected.join('、') : ''
  ].filter(Boolean).join('\n');
  // The parent never inserts project markup into its DOM. Scripts, forms,
  // popups and top-level navigation stay disabled in the sandboxed document.
  page.srcdoc = '<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src \'none\';style-src \'unsafe-inline\';base-uri \'none\';form-action \'none\'">'+
    '<style>body{color:#223737;font:17px/1.92 Georgia,serif;padding:0 1rem;overflow-wrap:anywhere}pre{white-space:pre-wrap}a{color:#13665f}h1,h2,h3{line-height:1.5}</style>'+
    (result.html || '<p>診断を確認して本文を修正してください。</p>');
}
function draft() {
  // Textareas normalize CRLF. Keep the YAML and unchanged lines at either
  // end byte-for-byte, even on cards with mixed line endings.
  if (!dirty()) return card.content;
  const previous = card.content.slice(header.length).split(/(?<=\n)/);
  const next = source.value.split(/(?<=\n)/);
  let start = 0, tail = 0;
  const same = (a,b) => a.replace(/\r\n$/, '\n') === b;
  const count = Math.min(previous.length, next.length);
  while (start < count && same(previous[start], next[start])) start++;
  while (start+tail < count && same(previous.at(-1-tail),next.at(-1-tail))) tail++;
  return header + previous.slice(0,start).join('') +
    next.slice(start,next.length-tail).join('').replace(/\n/g, ending) +
    previous.slice(previous.length-tail).join('');
}
async function preview() {
  if (!card) return;
  reviewed = undefined;
  const text = source.value;
  state('検査中…');
  const result = await api({action:'preview',id:card.id,revision:card.revision,content:draft()});
  if (source.value !== text) { queuePreview(); return; }
  showReport(result);
  if (result.valid) reviewed = text;
  $('hint').textContent = result.valid ? (dirty() ? '未保存の下書き' : '保存済みの版') : '検査エラー';
  state(result.valid ? (dirty() ? '変更を確認してから保存' : '検査完了') : '検査エラー。保存できません。', !result.valid);
}
function queuePreview() {
  clearTimeout(timer);
  timer = setTimeout(() => pending ? queuePreview() : task(preview,true), 750);
}
source.addEventListener('input', () => {
  reviewed = undefined;
  $('diff').hidden = true;
  $('diagnostics').textContent = '';
  $('hint').textContent = '前回のプレビュー';
  state(dirty() ? '未保存の変更あり' : '変更なし');
  controls();
  queuePreview();
});
$('preview').onclick = () => task(preview,true);
$('save').onclick = () => task(async () => {
  if (!dirty() || source.value !== reviewed) return;
  const content = draft();
  const result = await api({action:'save',id:card.id,revision:card.revision,content});
  if (result.valid === false) {
    reviewed = undefined;
    showReport(result);
    throw Error('検査エラー。元のカードを保持しました。');
  }
  card.content = content;
  card.revision = result.revision;
  saved = source.value;
  revision(card.revision);
  $('diff').hidden = true;
  $('hint').textContent = '保存済みの版';
  state('本文を保存しました。');
});

async function inspect(id) {
  const current = await api({action:'inspect',id});
  const prefix = current.content.match(/^---\r?\n[\s\S]*?^---(?:\r?\n|$)/m);
  if (!prefix || prefix.index !== 0) throw Error('YAML の区切りを判別できません。');
  card = current;
  header = prefix[0];
  source.value = card.content.slice(header.length);
  ending = card.content.slice(header.length).match(/\r?\n/)?.[0] ||
    (header.startsWith('---\r\n') ? '\r\n' : '\n');
  saved = source.value;
  reviewed = undefined;
  picker.value = id;
  $('counter').textContent = (picker.selectedIndex+1)+' / '+picker.length;
  revision(card.revision);
  $('noteHint').textContent = id + ' の保存済みの版にコメントを追加します。';
  $('diff').hidden = true;
  $('diagnostics').textContent = '';
  $('hint').textContent = '';
  page.srcdoc = '';
  await preview();
}
async function open(selected) {
  const result = await api({action:'open'});
  project = result;
  $('title').textContent = writing() ? '原稿の編集' : 'スライドの校閲';
  $('workspace').classList.toggle('slide',!writing());
  $('editor').hidden = $('showNotes').hidden = !writing();
  $('targetLabel').hidden = $('notes').hidden = writing();
  $('closeNotes').hidden = !writing();
  $('workspace').hidden = $('toolbar').hidden = false;
  $('previewTitle').textContent = writing() ? 'プレビュー' : 'スライドと校閲履歴';
  options(picker,writing() ? result.ids : result.frames.map(f => f.id));
  if (writing()) { await inspect(selected || picker.value); return; }
  const id = result.frames.some(f => f.id === selected) ? selected : picker.value;
  selectSlide(id, false);
  page.srcdoc = result.html;
  $('hint').textContent = '読み取り専用';
  state('確認済みの版を表示中');
}
function move(id, reload = false) {
  if (!id || pending) return;
  if ((dirty() || hasNote()) && !confirm('未保存の本文とコメントを破棄して移動しますか？')) {
    picker.value = writing() ? card.id : slide;
    return;
  }
  clearNote();
  $('path').textContent = '';
  if (!writing() && !reload) { selectSlide(id); return; }
  task(async () => {
    try { if (writing()) await inspect(id); else await open(id); }
    finally { if (writing() && card) picker.value = card.id; }
  });
}
picker.onchange = () => move(picker.value);
$('previous').onclick = () => move(picker.options[picker.selectedIndex-1]?.value);
$('next').onclick = () => move(picker.options[picker.selectedIndex+1]?.value);
$('reload').onclick = () => move(picker.value,true);
$('showNotes').onclick = () => {$('notes').hidden=false;};
$('closeNotes').onclick = () => {$('notes').hidden=true;};
$('removePoint').onclick = () => position(null);
$('text').oninput = controls;
$('selection').onclick = () => {
  const selection = page.contentWindow?.getSelection();
  if (!selection || !selection.toString().trim()) { state('プレビュー内の文章を選択してください。',true); return; }
  if (!writing() && !selectFromFrame(selection.anchorNode.parentElement)) return;
  $('quote').value = selection.toString().slice(0,2400);
  state('引用に反映しました。');
};
$('add').onclick = () => task(async () => {
  if (dirty()) return;
  const id = picker.value;
  const response = await api({action:'note', id, revision:writing() ? card.revision : project.revision,
    text:$('text').value, quote:$('quote').value, target:writing() ? '' : $('target').value, point:point || null});
  clearNote();
  $('path').textContent = '保存先　'+response.path;
  if (!writing()) await open(id);
  state('コメントを保存しました。');
});
window.addEventListener('beforeunload',event => {
  if (dirty() || hasNote()) {event.preventDefault();event.returnValue='';}
});
task(() => open());
