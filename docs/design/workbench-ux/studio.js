const $ = selector => document.querySelector(selector);
const $$ = selector => [...document.querySelectorAll(selector)];
const iconRef = name => '<svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><use href="#ic-'+name+'"/></svg>';
const sections = $$('.study');
const home = $('#home');
const folio = $('#folio');
const desk = $('#desk');
const paper = $('#paper');
const sample = $('#sample');
const pane = $('#review-pane');
const picker = $('#study-picker');
const mobile = window.matchMedia('(max-width:600px)');
let currentSheet = 0;
let currentNote = 'ferry';
let includeMap = true;
let reviewPage = 0;
let decision = '';
let origin = null;

function drawSheet(index) {
  const pair = sections[index].querySelector('.pair');
  if (pair.children.length) return;
  for (const [position, [heading, caption, draw]] of studies[index].entries()) {
    const figure = document.createElement('figure');
    figure.className = 'half';
    const identifier = 'study-' + index + '-' + position;
    figure.innerHTML = '<header><i aria-hidden="true">'+(position ? 'b.' : 'a.')+'</i><h2 id="'+identifier+'">'+heading+'</h2></header>'
      + '<svg class="study-svg" role="img" aria-labelledby="'+identifier+' '+identifier+'-caption" viewBox="0 0 500 320">'+draw()+'</svg>'
      + '<figcaption id="'+identifier+'-caption">'+caption+'</figcaption>';
    pair.append(figure);
  }
}

const coverLink = $('[data-nav="home"]');
const studyLink = $('[data-nav="sketch"]');
function showLocation(moveFocus) {
  const index = sections.findIndex(s => '#'+s.id === location.hash);
  home.hidden = index >= 0;
  folio.hidden = index < 0;
  const browsing=folderBrowser.sync(moveFocus);
  const activeLink=index >= 0 ? studyLink : browsing ? $('[data-nav="folders"]') : coverLink;
  for(const link of $$('[data-nav]')) {
    if(link===activeLink) link.setAttribute('aria-current','page'); else link.removeAttribute('aria-current');
  }
  home.querySelector('h1').textContent=browsing?'文件夹浏览':'写作工作台';
  $('.preview-top .switch').hidden=browsing;
  $('#folder-foot').hidden=!browsing;
  $('.ref').hidden=browsing;
  for (const [i,section] of sections.entries()) section.hidden = i !== index;
  if (index >= 0) {
    currentSheet = index;
    drawSheet(index);
    picker.value = sections[index].id;
    studyLink.href = '#'+sections[index].id;
    $('#prev').disabled = !index;
    $('#next').disabled = index === sections.length - 1;
    document.title = studies[index][0][0]+' · Pica 工作台设计';
  } else document.title = 'Pica 工作台设计';
  if (index < 0) {
    const rough = location.hash === '#layout';
    $('#rough').hidden = !rough;
    desk.hidden = rough;
    $('.below').hidden = rough || browsing;
    for (const item of $$('[data-content]')) item.setAttribute('aria-pressed',String(item.dataset.content === (rough ? 'rough' : includeMap ? 'map' : 'text')));
  }
  if (moveFocus && !browsing && location.hash !== '#main') {
    window.scrollTo(0,0);
    (index < 0 ? home : sections[index]).querySelector('h1').focus({preventScroll:true});
  }
}
window.addEventListener('hashchange',() => showLocation(true));
picker.addEventListener('change',() => location.hash = picker.value);
$('#prev').addEventListener('click',() => location.hash = sections[currentSheet - 1].id);
$('#next').addEventListener('click',() => location.hash = sections[currentSheet + 1].id);
$('#theme').addEventListener('click', event => {
  const dark = document.documentElement.dataset.theme !== 'dark';
  document.documentElement.dataset.theme = dark ? 'dark' : 'light';
  const button = event.currentTarget;
  button.innerHTML = iconRef(dark ? 'sun' : 'moon');
  button.title = dark ? '切换到浅色预览' : '切换到深色预览';
  button.setAttribute('aria-label',button.title);
});

const map = '<figure><img width="780" height="206" src="ferry-map.svg" alt="渡口踏查示意图，虚线串起老渡口、候船亭和南街三个观察点。"><figcaption>图 1　沿南岸的踏查路线。虚线标出步行经过的三个地方。</figcaption></figure>';
const notes = {
  ferry: {name:'渡口的清晨', folder:'现场笔记', date:'2026 年 4 月 18 日　星期六', body:()=>
    '<p>六点十分，第一班船还在河心。卖菜的人把竹筐放在第三级台阶上，坐下来等。河这边很静，能听见对岸收缆绳的声音。</p>'
    +(includeMap ? map : '')+'<h3>候船的人</h3><p>船将靠岸时，等候的人没有立刻起身。直到船工把跳板推上岸，大家才拎起各自的东西，从屋檐下一起走出来。</p>'
    +'<h3>下次走访</h3><p>'+ (decision==='accepted'?'周五下午进行走访。':'下午进行走访。')+'带上这张路线图，请船工标出涨水时的停靠点。</p>'},
  water: {name:'水位与台阶',folder:'现场笔记',date:'2026 年 4 月 16 日　星期四',body:()=>
    '<p>今天的水刚到第三级台阶。石头上还留着昨天退水的一圈白印，很薄，蹲下来才看得清。</p><h3>记水位的方法</h3><p>每次从同一阶拍一张照片，记下时间和船头的位置。沿岸的石阶比岸上的刻度更容易认。</p>'},
  voices: {name:'船上的声音',folder:'现场笔记',date:'2026 年 4 月 14 日　星期二',body:()=>
    '<p>开船以前，先听到的是鞋底碰到跳板，然后才是发动机。船工说，他闭着眼也能听出最后一辆自行车有没有上船。</p><h3>录音摘记</h3><p>06:18　跳板收起。对岸有人喊了一声，船头还没有转过去。</p>'},
  questions: {name:'访谈提纲',folder:'访谈',date:'2026 年 4 月 17 日　星期五',body:()=>
    '<p>先请船工在图上标出平时靠岸的位置。谈到具体的一趟船时，再追问当天的时间与水位。</p><h3>想问的问题</h3><p>雨季会换一个地方等船吗？</p><p>'+(decision==='accepted'?'涨水以后，第一班船停靠哪一级台阶？':'第一班船停在哪里？')+'</p>'},
  index: {name:'资料索引',folder:'资料',date:'2026 年 4 月 12 日　星期日',body:()=>
    '<p>把走访期间用到的底图、录音和照片按地点放在一起。每份现场笔记的末尾记录对应的资料名。</p><h3>南岸</h3><p>老渡口底图、候船亭外观、四月晨班录音。</p>'},
  route: {name:'南岸步行路线',folder:'沿岸底图',date:'2026 年 4 月 15 日　星期三',body:()=>
    '<p>从老渡口沿南岸走到候船亭，再向东去南街。涨水时可从街口的台阶回到上层人行道。</p>'+map},
  calendar: {name:'走访日程',folder:'田野记录',date:'2026 年 4 月',body:()=>
    '<h3>四月十八日</h3><p>六点到老渡口，随第一班船过河，记录两岸的候船位置。</p><h3>下一次</h3><p>带上整理后的路线图，请船工确认涨水时的停靠点。</p>'},
};
function renderNote() {
  const note = notes[currentNote];
  $('#crumb').textContent = note.folder;
  $('#file-name').textContent = note.name+'.md';
  sample.innerHTML = '<h2>'+note.name+'</h2><p class="date">'+note.date+'</p>'+note.body();
  for (const [i,p] of [...sample.querySelectorAll('p:not(.date)')].entries()) {
    p.tabIndex = -1;
    p.dataset.paragraph = i;
  }
  for (const file of $$('[data-note]')) {
    if (file.dataset.note === currentNote) file.setAttribute('aria-current','page');
    else file.removeAttribute('aria-current');
  }
}
function updateTools() {
  const sidebar = $('#sidebar');
  const open = !desk.classList.contains('folded') && !desk.classList.contains('focused');
  sidebar.setAttribute('aria-expanded',String(open));
  $('#focus').setAttribute('aria-pressed',String(desk.classList.contains('focused')));
  $('#focus').setAttribute('aria-label',desk.classList.contains('focused') ? '退出专注视图' : '进入专注视图');
  $('#focus').title = $('#focus').getAttribute('aria-label');
}
function openNote(name) {
  if (origin) returnToNote();
  pane.hidden = true;
  paper.hidden = false;
  origin = null;
  currentNote = name;
  renderNote();
  paper.scrollTop = 0;
  if (mobile.matches) desk.classList.add('folded');
  updateTools();
}
for (const button of $$('[data-content]')) button.addEventListener('click',() => {
  if (button.dataset.content === 'rough') {
    history.replaceState(null,'','#layout');
  } else {
    includeMap = button.dataset.content === 'map';
    history.replaceState(null,'','#workspace');
    openNote('ferry');
  }
  showLocation(false);
});
$('#sidebar').addEventListener('click',() => {
  if (desk.classList.contains('focused')) desk.classList.remove('focused','folded');
  else desk.classList.toggle('folded');
  updateTools();
});
$('#focus').addEventListener('click',() => {desk.classList.toggle('focused');updateTools()});
function applyWidth() {
  desk.classList.toggle('folded',mobile.matches);
  updateTools();
}
mobile.addEventListener('change',applyWidth);

const diffs = [
  ['渡口的清晨.md','下次走访','下午进行走访。','周五下午进行走访。'],
  ['访谈提纲.md','想问的问题','第一班船停在哪里？','涨水以后，第一班船停靠哪一级台阶？']
];
function renderReview() {
  const [file,heading,before,after] = diffs[reviewPage];
  const controls = reviewPage === 0 ? '<button class="primary" data-act="next">下一页</button>' :
    '<button data-act="previous">上一页</button><button class="primary" data-act="accept">接受整份提案</button><button data-act="reject">拒绝整份提案</button>';
  pane.innerHTML = '<article class="review-copy"><p class="eyeline">Agent 提案　'+(reviewPage+1)+' / 2 页</p><h2 tabindex="-1">'+heading+'</h2><p>'+file+'</p><del>−　'+before+'</del><ins>+　'+after+'</ins><p class="eyeline">这份提案共修改 2 个文件。</p><div class="actions">'+controls+'<button data-act="back">返回写作</button></div></article>';
  pane.scrollTop = 0;
  pane.querySelector('h2').focus({preventScroll:true});
}
function openReview() {
  if (!pane.hidden || decision) return;
  const visibleLine = [...sample.querySelectorAll('[data-paragraph]')].find(p=>p.getBoundingClientRect().bottom > paper.getBoundingClientRect().top);
  const focus = sample.contains(document.activeElement) ? document.activeElement : visibleLine;
  origin = {scroll:paper.scrollTop, paragraph:focus?.dataset.paragraph};
  paper.hidden = true;
  pane.hidden = false;
  $('#review-open').hidden = true;
  renderReview();
}
function returnToNote() {
  pane.hidden = true;
  paper.hidden = false;
  renderNote();
  const para = sample.querySelector('[data-paragraph="'+origin?.paragraph+'"]') || sample;
  para.focus({preventScroll:true});
  paper.scrollTop = origin?.scroll || 0;
  origin = null;
  $('#review-open').hidden = false;
  $('#review-open').innerHTML = decision ? iconRef('check')+'重播审阅示例' : iconRef('review')+'1 项待审';
}
pane.addEventListener('click',event => {
  const action = event.target.closest('[data-act]')?.dataset.act;
  if (!action) return;
  if (action === 'back') return returnToNote();
  if (action === 'next' || action === 'previous') {
    reviewPage = action === 'next' ? 1 : 0;
    return renderReview();
  }
  decision = action === 'accept' ? 'accepted' : 'rejected';
  pane.innerHTML = '<article class="review-copy"><p class="eyeline">Agent 提案</p><h2 tabindex="-1">'+(decision==='accepted'?'已接受整份提案':'已拒绝整份提案')+'</h2><p>'+(decision==='accepted'?'两篇笔记已应用修改。':'两篇笔记保留原文。')+'</p><div class="actions"><button class="primary" data-act="back">回到原段落</button></div></article>';
  pane.querySelector('h2').focus({preventScroll:true});
});
$('#review-open').addEventListener('click',()=> {
  if (decision) { decision='';reviewPage=0;renderNote(); }
  openReview();
});
document.addEventListener('keydown',event => {
  if (event.key !== 'Escape' || event.isComposing || home.hidden) return;
  if (!pane.hidden) return returnToNote();
  if (mobile.matches && !desk.classList.contains('folded')) {
    desk.classList.add('folded');updateTools();$('#sidebar').focus();
  } else if (desk.classList.contains('focused')) {
    desk.classList.remove('focused');updateTools();$('#focus').focus();
  }
});
const folderBrowser=createFolderBrowser();
renderNote();
applyWidth();
showLocation(false);
