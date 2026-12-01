// The sample filesystem is shared by the tree, the three folder views and the reader.
function createFolderBrowser() {
  const dirs = {
    root: {name:'田野记录', items:['field','interviews','sources','calendar']},
    field: {name:'现场笔记', items:['ferry','water','voices'], tint:'sage'},
    interviews: {name:'访谈', items:['questions','inbox'], tint:'ochre'},
    sources: {name:'资料', items:['index','maps'], tint:'blue'},
    maps: {name:'沿岸底图', items:['route'], tint:'blue'},
    inbox: {name:'待整理', items:[], tint:'ochre'}
  };
  const modified = {field:'04-18',interviews:'04-17',sources:'04-16',maps:'04-15',inbox:'04-11',
    ferry:'04-18',water:'04-16',voices:'04-14',questions:'04-17',index:'04-12',calendar:'04-10',route:'04-15'};
  const parent = new Map();
  for (const [id,dir] of Object.entries(dirs)) for (const child of dir.items) parent.set(child,id);
  const name = id => (dirs[id] || notes[id]).name;
  const pathTo = id => id === 'root' ? '#folders' : '#folders/'+id;
  const chain = id => id ? [...chain(parent.get(id)),id] : [];
  const tree = $('#folder-tree'), shelf = $('#shelf'), items = $('#shelf-items'), trail = $('#folder-trail');
  const opened = new Set(['field']);
  const views = new Map();
  let directory = 'root';
  let active = false;
  let reading = false;
  let lastMode = 'gallery';
  function state(id=directory) {
    if (!views.has(id)) views.set(id,{mode:lastMode,sort:'date',selected:null,scroll:{}});
    return views.get(id);
  }
  function order(id, sort=state().sort) {
    return [...dirs[id].items].sort((a,b)=> Number(!!dirs[b])-Number(!!dirs[a])
      || (sort==='date' ? modified[b].localeCompare(modified[a]) : 0)
      || name(a).localeCompare(name(b),'zh-CN') || a.localeCompare(b));
  }
  function count(id) {
    const files = dirs[id].items.filter(k=>!dirs[k]).length;
    const folders = dirs[id].items.length-files;
    return [folders && folders+' 个文件夹', files && files+' 篇笔记'].filter(Boolean).join('，') || '空文件夹';
  }
  const snippets = new Map();
  function excerpt(id) {
    if (!snippets.has(id)) {
      const template = document.createElement('template');
      template.innerHTML = notes[id].body();
      const paras = [...template.content.querySelectorAll('p')].map(p=>p.textContent);
      snippets.set(id, {text:paras[0] || '', next:template.content.querySelector('h3')?.textContent || ''});
    }
    return snippets.get(id);
  }
  const safe = value => String(value).replace(/[&<>"]/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));
  const hasMap = id => id==='ferry' || id==='route';
  function paperFace(id) {
    const {text,next}=excerpt(id);
    return '<span class="mini-page'+(hasMap(id)?' illustrated':'')+'"><b>'+name(id)+'</b><span class="mini-copy">'+safe(text)+'</span>'
      +(hasMap(id) ? '<img src="ferry-map.svg" loading="lazy" alt="">' :
        '<strong>'+safe(next)+'</strong><span class="paper-rules"></span>')+'</span>';
  }
  function thumbnail(id) {
    if (!dirs[id]) return '<span class="thumb document-thumb" aria-hidden="true">'+paperFace(id)+'</span>';
    const child=dirs[id].items.find(k=>!dirs[k]);
    return '<span class="thumb pocket '+dirs[id].tint+'" aria-hidden="true"><span class="tab-back"></span>'
      +(child ? '<span class="rear-page"></span>'+paperFace(child) : '')
      +'<span class="pocket-front"></span></span>';
  }
  function drawTree() {
    function level(id,depth) {
      return dirs[id].items.map(k=>{
        const offset = '--level:'+depth;
        if (!dirs[k]) return '<button class="file tree-note" style="'+offset+'" data-note="'+k+'">'+iconRef('note')+name(k)+'</button>';
        return '<div class="tree-line" style="'+offset+'"><button class="disclosure" data-fold="'+k+'" aria-label="'+(opened.has(k)?'收起':'展开')+name(k)+'" aria-expanded="'+opened.has(k)+'" aria-controls="tree-'+k+'">'+iconRef('right')+'</button>'
          +'<button class="folder-name" data-go="'+k+'">'+iconRef('folder')+name(k)+'</button></div><div id="tree-'+k+'"'+(opened.has(k)?'':' hidden')+'>'+level(k,depth+1)+'</div>';
      }).join('');
    }
    tree.innerHTML = level('root',0);
    for (const el of desk.querySelectorAll('.tree [data-go], .tree [data-note]')) {
      const selected=active && !reading ? el.dataset.go===directory : el.dataset.note===currentNote;
      if(selected) el.setAttribute('aria-current','page'); else el.removeAttribute('aria-current');
    }
  }
  function select(id) {
    state().selected=id;
    for(const btn of items.querySelectorAll('[data-entry]')) btn.classList.toggle('selected',btn.dataset.entry===id);
  }
  function goDirectory(id) {
    if (!dirs[id]) return;
    if (parent.get(id)===directory && active) select(id);
    location.hash=pathTo(id);
    if (mobile.matches) { desk.classList.add('folded');updateTools(); }
  }
  function goNote(id) {
    const owner=parent.get(id);
    state(owner).selected=id;
    location.hash='#folders/'+owner+'/note/'+id;
  }
  function button(id,body,cls='') {
    return '<button type="button" class="'+cls+(state().selected===id?' selected':'')+'" data-entry="'+id+'" aria-label="'+name(id)+'，'+(dirs[id]?'文件夹':'笔记')+'">'+body+'</button>';
  }
  function gallery(ids) {
    return '<div class="gallery">'+ids.map(id=>button(id,thumbnail(id)+'<span class="card-name">'+name(id)+'</span><span class="card-meta">'
      +(dirs[id]?count(id):'Markdown　'+modified[id].replace('-','/'))+'</span>','shelf-card')).join('')+'</div>';
  }
  function list(ids) {
    return '<div class="file-list"><div class="list-head"><span>名称</span><span>类型</span><span>修改时间</span></div>'
      +ids.map(id=>button(id,'<span class="row-name">'+iconRef(dirs[id]?'folder':'note')+name(id)+'</span><span class="row-type">'+(dirs[id]?'文件夹':'Markdown')+'</span><time datetime="2026-'+modified[id]+'">04 月 '+modified[id].slice(3)+' 日</time>','list-row')).join('')+'</div>';
  }
  function columnButton(id,scope,chosen) {
    return '<button class="col-row'+(id===chosen?' chosen':'')+'" data-'+scope+'="'+id+'">'+iconRef(dirs[id]?'folder':'note')+'<span>'+name(id)+'</span>'+(dirs[id]?iconRef('right'):'')+'</button>';
  }
  function columnPreview(id) {
    if (!id) return '<p class="column-hint">选择一个条目预览</p>';
    if (dirs[id]) return '<h4>'+name(id)+'</h4><p class="column-caption">'+count(id)+'</p>'
      +order(id).map(k=>columnButton(k,'descend')).join('')+'<button class="open-entry" data-direct="'+id+'">进入文件夹</button>';
    return '<article class="pre-read"><h4>'+name(id)+'</h4><p>'+safe(excerpt(id).text)+'</p>'
      +(hasMap(id)?'<img src="ferry-map.svg" alt="南岸踏查路线">':'')+'<button class="open-entry" data-direct="'+id+'">打开笔记</button></article>';
  }
  function columns(ids) {
    const ancestor=parent.get(directory);
    const peers=ancestor ? order(ancestor).filter(id=>dirs[id]) : ['root'];
    return '<div class="columns"><div class="ancestor-col"><h3>'+(ancestor?name(ancestor):'工作区')+'</h3>'
      +peers.map(k=>columnButton(k,'parent',directory)).join('')+'</div>'
      +'<div class="current-col"><h3>'+name(directory)+'</h3>'+ids.map(k=>columnButton(k,'entry',state().selected)).join('')+'</div>'
      +'<div class="preview-col" aria-label="所选条目预览">'+columnPreview(state().selected)+'</div></div>';
  }
  function redraw() {
    const s=state(), ids=order(directory);
    if (!ids.includes(s.selected)) s.selected=s.mode==='columns' ? ids[0] : null;
    $('#shelf-title').textContent=name(directory);
    $('#shelf-count').textContent=count(directory);
    $('#shelf-sort').value=s.sort;
    for(const btn of $('#shelf-modes').children) btn.setAttribute('aria-pressed',String(s.mode===btn.dataset.mode));
    if(ids.length) items.innerHTML = s.mode==='gallery' ? gallery(ids) : s.mode==='list' ? list(ids) : columns(ids);
    else items.innerHTML='<div class="empty-shelf">'+thumbnail(directory)+'<h3>这里还没有内容</h3><a href="'+pathTo(parent.get(directory)||'root')+'">返回'+name(parent.get(directory)||'root')+'</a></div>';
  }
  function restoreEntry(focus) {
    const btn=items.querySelector('[data-entry="'+state().selected+'"]');
    if (focus) (btn || $('#shelf-title')).focus({preventScroll:true});
    const saved=state().scroll[state().mode];
    if (saved != null) shelf.scrollTop=saved;
    else if (btn) btn.scrollIntoView({block:'nearest',container:'nearest'});
    else shelf.scrollTop=0;
  }
  function drawTrail(note) {
    const parts=chain(directory);
    trail.innerHTML=(note?'<a class="return-shelf" href="'+pathTo(directory)+'" title="回到文件夹" aria-label="回到文件夹">'+iconRef('back')+'</a>':'')
      +parts.map((k,i)=>(i?'<span aria-hidden="true">/</span>':'')+(i===parts.length-1 && !note ? '<span aria-current="page">'+name(k)+'</span>' : '<a href="'+pathTo(k)+'">'+name(k)+'</a>')).join('')
      +(note?'<span aria-hidden="true">/</span><span aria-current="page">'+name(note)+'.md</span>':'');
  }
  function sync(focus) {
    const [,routeFolder,maybeNote,noteId]=location.hash.slice(1).split('/');
    const incoming=/^#folders(?:\/|$)/.test(location.hash);
    const wasReading=reading, wasActive=active, oldDir=directory;
    if (active && !reading) state().scroll[state().mode]=shelf.scrollTop;
    active=incoming;
    reading=incoming && maybeNote==='note' && !!notes[noteId] && parent.get(noteId)===(routeFolder||'root');
    shelf.hidden=!incoming || reading;
    trail.hidden=!incoming;
    for (const el of [$('#crumb'),$('.appbar .slash'),$('#file-name')]) el.hidden=incoming;
    if (incoming) {
      directory=Object.hasOwn(dirs,routeFolder) ? routeFolder : 'root';
      for (const id of chain(directory)) opened.add(id);
      if (!reading && wasActive && oldDir!==directory && parent.get(oldDir)===directory) state().selected=oldDir;
      lastMode=state().mode;
      if (reading) {
        state().selected=noteId;
        if (!wasReading || currentNote!==noteId) openNote(noteId);
      } else {
        if (origin) returnToNote();
        paper.hidden=true; pane.hidden=true;
        redraw();
      }
      drawTrail(reading ? noteId : null);
    } else if (wasActive) {
      if (origin) returnToNote();
      paper.hidden=false; pane.hidden=true;
    }
    $('.status').hidden=incoming && !reading;
    drawTree();
    if(incoming && !reading) restoreEntry(focus);
    if(reading && focus) sample.focus({preventScroll:true});
    return incoming;
  }
  function activate(id) { if (dirs[id]) goDirectory(id); else goNote(id); }
  function preview(id) {
    select(id);
    const area=items.querySelector('.preview-col');
    if(!area) return;
    for (const btn of items.querySelectorAll('[data-entry]')) btn.classList.toggle('chosen',btn.dataset.entry===id);
    area.innerHTML=columnPreview(id);
  }
  desk.querySelector('.tree').addEventListener('click',event=>{
    const btn=event.target.closest('button');
    if(!btn) return;
    const {fold,go,note}=btn.dataset;
    if(fold) {
      if(opened.has(fold)) opened.delete(fold); else opened.add(fold);
      drawTree();tree.querySelector('[data-fold="'+fold+'"]').focus({preventScroll:true});
    } else if(go) goDirectory(go);
    else if(note) {
      if(active) goNote(note);
      else {openNote(note);drawTree();}
    }
  });
  $('#crumb').addEventListener('click',()=>{state(parent.get(currentNote)).selected=currentNote;goDirectory(parent.get(currentNote));});
  $('#shelf-modes').addEventListener('click',event=>{
    const mode=event.target.closest('[data-mode]')?.dataset.mode;
    if(!mode||mode===state().mode) return;
    state().scroll[state().mode]=shelf.scrollTop;
    state().mode=mode; lastMode=mode;
    redraw();restoreEntry(false);
  });
  $('#shelf-sort').addEventListener('change',event=>{
    state().sort=event.target.value;redraw();restoreEntry(false);
  });
  items.addEventListener('click',event=>{
    const btn=event.target.closest('button');
    if (!btn) return;
    const {entry, direct, descend, parent:peer}=btn.dataset;
    if(direct || descend || peer) activate(direct || descend || peer);
    else if(entry && state().mode==='columns') preview(entry);
    else if(entry) {select(entry);activate(entry);}
  });
  items.addEventListener('dblclick',event=>{
    const entry=event.target.closest('[data-entry]')?.dataset.entry;
    if(entry && state().mode==='columns') activate(entry);
  });
  items.addEventListener('focusin',event=>{
    const entry=event.target.closest('[data-entry]')?.dataset.entry;
    if(entry && state().mode!=='columns') select(entry);
  });
  items.addEventListener('keydown',event=>{
    if(event.isComposing || event.altKey || event.ctrlKey || event.metaKey) return;
    const btn=event.target.closest('[data-entry]');
    if(!btn) return;
    const id=btn.dataset.entry, mode=state().mode;
    const rows=[...items.querySelectorAll('[data-entry]')];
    const i=rows.indexOf(btn);
    if(mode==='columns' && ['Enter','ArrowRight'].includes(event.key)) {
      event.preventDefault();select(id);activate(id);return;
    }
    if(mode==='columns' && event.key==='ArrowLeft' && parent.has(directory)) {
      event.preventDefault();goDirectory(parent.get(directory));return;
    }
    const across=mode==='gallery' ? rows.filter(el=>el.offsetTop===rows[0].offsetTop).length : 1;
    const steps={ArrowUp:-across,ArrowDown:across,Home:-rows.length,End:rows.length};
    if(mode==='gallery') {steps.ArrowLeft=-1;steps.ArrowRight=1;}
    if(!(event.key in steps)) return;
    event.preventDefault();
    const next=rows[Math.max(0,Math.min(rows.length-1,i+steps[event.key]))];
    next.focus();
    if(mode==='columns') preview(next.dataset.entry);
  });
  return {sync};
}
