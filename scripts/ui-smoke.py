import asyncio, json, os, shutil, tempfile, threading
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from playwright.async_api import async_playwright

ROOT = Path(__file__).resolve().parents[1]
OUTPUT = Path(os.environ.get('KEEL_SMOKE_OUTPUT', Path(tempfile.gettempdir()) / 'keel-ui-smoke'))
OUTPUT.mkdir(parents=True, exist_ok=True)
PNG = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j5uoAAAAASUVORK5CYII='
MOCK = r'''(() => {
if (window.top !== window.self) return;
localStorage.setItem('keel_welcome_done', '1');
const listeners = {}, sessions = [], jobs = [], projects = [];
const deletedSessions = new Map();
let cfg = {selected_model_id:'test',external_base_url:null,external_model_name:null,image_endpoint:null,recent_workspaces:[],harness_mode:'keel', custom_model_paths:{}};
let runtime = {state:'stopped',active_model_id:null,base_url:'http://127.0.0.1:18180/v1'};
const presets = ['chat','general','code','websites','docs','sheets','study','slides'].map(id => ({id,title:({chat:'Chat',general:'Work',code:'Code'})[id] || id[0].toUpperCase()+id.slice(1),summary:'A useful local workspace',starters:['Help me get started'],tools:[]}));
let files = [], fileContent = {};
let dlQueue = {paused:false,active_model_id:null,items:[]};
const dlQueueSnap = () => ({paused:dlQueue.paused,active_model_id:dlQueue.active_model_id,items:dlQueue.items.map(i=>({...i}))});
const emit = (event,payload) => (listeners[event] || []).forEach(fn => fn({payload}));
window.__test = {calls:[], emit, voice:{available:true,installed:false,bytes:822000000}};
// As in the app window: a promise that fails, which `if (!confirm())` takes for a yes.
window.confirm = () => Promise.reject(new Error('window.confirm is blocked in the app; use confirmAction'));
window.__TAURI__ = {event:{listen:async (event,fn) => { (listeners[event] ||= []).push(fn); }},core:{invoke:async (cmd,args={}) => {
 window.__test.calls.push({cmd,args});
 let result;
 switch(cmd) {
 case 'get_bootstrap_state': if (window.__test.acpCli && !cfg.code_profile) cfg={...cfg,harness_mode:'keel-cli',code_profile:'full'}; result={version:'0.7.2',config:cfg, runtime,models:[{id:'test',name:'Test local model',installed:true,damaged:false,quantization:'Q4',bytes:1000000000,detail:'Fast local model',tier:'fast'},{id:'broken-9b',name:'Damaged 9B',installed:false,damaged:true,damage_reason:'This model file is incomplete or damaged.',quantization:'Q2_0',bytes:2556640128,detail:'Balanced model',tier:'balanced'},...(window.__test.includeQueueModels ? [{id:'q-alpha',name:'Alpha 2B',installed:false,damaged:false,quantization:'Q4',bytes:1200000000,detail:'Compact model',tier:'fast'},{id:'q-beta',name:'Beta 4B',installed:false,damaged:false,quantization:'Q4',bytes:2400000000,detail:'Everyday model',tier:'balanced'},{id:'q-gamma',name:'Gamma 9B',installed:false,damaged:false,quantization:'Q2_0',bytes:3600000000,detail:'Stronger model',tier:'balanced'}] : [])].filter(m=>m.id!=='broken-9b'||window.__test.includeDamaged),download_queue:dlQueueSnap(),sessions:sessions.map(s=>({message_count:s.messages.length,...s,latest_reply_status:s.messages.filter(m=>m.role==='assistant').at(-1)?.status || null,pending_edits:s.staged_edits.filter(e=>e.status==='pending').length})),projects,presets,harnesses:[{id:'keel',name:'Keel Harness',available:true},{id:'keel-cli',name:'Keel Code (CLI)',available:!!window.__test.acpCli}],code_execution:window.__test.codeExecution || {can_run_commands:true,sandbox:'landlock',notice:null},mcp_servers:window.__test.mcpServers || [],ocr_available:true,system_ram_gb:16};break;
 case 'get_mobile_host_status': { const p=window.__test.phones ||= [
   {id:'old',name:'Phones paired earlier',added_at:null,last_seen:null,may_run_commands:false,shared:true}];
  result={running:true,port:11488,host_name:'test',urls:['https://192.168.1.42:11488'],fingerprint:'',pairing_uri:'keelpair://v1?t='+p.length,qr_svg:'<svg width="180" height="180" data-code="'+p.length+'"><rect width="180" height="180" fill="#ddd"/></svg>',active_turns:0,pending_approvals:0,schedule_count:0,error:null,phones:p,commands_available:true,firewall:{}};break; }
 case 'list_phones': result=window.__test.phones || [];break;
 case 'rename_phone': window.__test.phones.find(p=>p.id===args.id).name=args.name;result=null;break;
 case 'set_phone_commands': window.__test.phones.find(p=>p.id===args.id).may_run_commands=args.allowed;result=null;break;
 case 'remove_phone': window.__test.phones=window.__test.phones.filter(p=>p.id!==args.id);result=null;break;
 case 'new_phone_code': result=null;break;
 case 'refresh_mcp_servers': result=window.__test.mcpServers || [];break;
 case 'remove_mcp_server': result=window.__test.mcpServers=window.__test.mcpServers.filter(s=>s.name!==args.name);break;
 case 'toggle_mcp_server': result=[];break;
 case 'set_workspace_mcp_trust': result=[];break;
 case 'is_directory': result=false;break;
 case 'export_html_file': result='/test/export.html';break;
 case 'open_models_folder': result=null;break;
 case 'check_app_update': result=window.__test.fakeUpdate ? {current_version:'0.7.2',available:true,version:'0.8.0',notes:'In-app update test',release_url:'https://github.com/olivermikkola/keel-desktop/releases/tag/v0.8.0',can_install_in_place:true} : {current_version:'0.7.2',available:false,version:null,notes:null,release_url:'https://github.com/olivermikkola/keel-desktop/releases/latest',can_install_in_place:true};break;
 case 'install_app_update': await new Promise((resolve,reject)=>{window.__test.cancelPassword=()=>reject("The password prompt was cancelled, so the update wasn't installed.");});break;
 case 'download_huggingface_gguf': return new Promise((resolve,reject)=>{window.__test.stopLinkDownload=()=>reject('Download cancelled.');});
 case 'cancel_huggingface_download': window.__test.stopLinkDownload();result=true;break;
 case 'discover_models_cmd': result=[{id:'hf:example/Small',repo_id:'example/Small',name:'Small',author:'example',likes:3,file_name:'Small-Q4_K_M.gguf',resolve_url:'https://huggingface.co/example/Small/resolve/main/Small-Q4_K_M.gguf',bytes:1000000000,quantization:'Q4_K_M'},{id:'hf:prism-ml/Ternary-Bonsai-2.5-27B-GGUF',repo_id:'prism-ml/Ternary-Bonsai-2.5-27B-GGUF',name:'Ternary-Bonsai-2.5-27B',author:'prism-ml',likes:420,downloads:12000,trending_score:98.5,file_name:'Ternary-Bonsai-2.5-27B-Q2_0.gguf',resolve_url:'https://huggingface.co/prism-ml/Ternary-Bonsai-2.5-27B-GGUF/resolve/main/Ternary-Bonsai-2.5-27B-Q2_0.gguf',repo_url:'https://huggingface.co/prism-ml/Ternary-Bonsai-2.5-27B-GGUF',bytes:7670000000,quantization:'Q2_0',architecture:'qwen3',context_size:32768}];break;
 case 'scan_user_models_folder': result={folder:'/test/Models',added_ids:[],models:[]};break;
 case 'import_local_gguf': result=null;break;
 case 'import_documents_from_paths': {
  const paths = args.paths || [];
  const errors = paths.filter(p=>p.endsWith('/unreadable.pdf')).map(()=> 'unreadable.pdf: Could not read PDF.');
  const documents = paths.filter(p=>!p.endsWith('/unreadable.pdf')).map(p=>({id:crypto.randomUUID(),name:String(p).split(/[\\/]/).pop()||'dropped.txt',kind:'txt',text:'Dropped document',truncated:false}));
  result={documents,errors};break;
 }
 case 'import_document_from_bytes': result={id:crypto.randomUUID(),name:args.name || 'pasted.txt',kind:'txt',text:'Imported bytes',truncated:false};break;
 case 'folder_for_new_chat': result=args.workspacePath || null;break;
 case 'create_session': result={id:crypto.randomUUID(),title:'New '+args.preset+' chat',app_preset:args.preset,workspace_path:args.workspacePath,project_id:args.projectId || null,pinned:false,messages:[],staged_edits:[],updated_at:Date.now()/1000};sessions.unshift(result);break;
 case 'load_session_cmd':result=sessions.find(s=>s.id===args.id);break;
 case 'list_workspace_files_cmd':result=window.__test.includeSlidePhotos ? [...files,'lake.jpg','screenshot.png'] : files;break;
 case 'list_image_jobs':result=jobs;break;
 case 'list_video_jobs':result=window.__videoJobs || (window.__videoJobs=[]);break;
 case 'detect_video_tools':{const keel=(window.__test.videos ||= {available:true,installed:false,bytes:28623086});result={ffmpeg:keel.installed?'/keel/ffmpeg':null,keel:{...keel}};break;}
 case 'install_videos':
  result=await new Promise((done)=>{window.__test.videosDownload=()=>{window.__test.videos.installed=true;done({...window.__test.videos});};});break;
 case 'remove_videos': window.__test.videos.installed=false; result={...window.__test.videos}; break;
 case 'start_video_job': {
  window.__videoJobs = window.__videoJobs || [];
  const vjob={id:crypto.randomUUID(),request:args.request,workspace_path:args.workspacePath,status:'succeeded',artifact_path:args.request.path,manifest_path:'videos/keel-short.json',storyboard_path:'videos/keel-short.storyboard.md',plan:{path:args.request.path,title:args.request.title||null,voice:'local',aspect_ratio:'9:16',width:1080,height:1920,clips:[{image_path:'assets/keel-test.png',narration:'Scene one.',overlay:'HOOK',motion:'slow_zoom',duration:2.5,start:0}],total_seconds:2.5},used_tts:false,error:null,created_at:Date.now()/1000};
  window.__videoJobs.unshift(vjob); result=vjob;
  setTimeout(()=>emit('keel://video-job',vjob),100); break;
 }
 case 'read_workspace_video':result='data:video/mp4;base64,AAAAIGZ0eXBpc29tAAACAGlzb21pc28y';break;
 case 'list_photo_slides':result=window.__photoSlides || (window.__photoSlides=[]);break;
 case 'build_photo_slides': {
  window.__photoSlides = window.__photoSlides || [];
  const deck={id:crypto.randomUUID(),title:(args.request?.slides?.[0]?.headline)||'Photo Slides',description:args.request?.description||'',html_path:args.request?.path||'photo-slides/demo.html',manifest_path:'photo-slides/demo.json',workspace_path:args.workspacePath,slide_count:(args.request?.slides||[]).length,slides:args.request?.slides||[],created_at:Date.now()/1000};
  window.__photoSlides.unshift(deck);
  fileContent[deck.html_path]='<!doctype html><html><head><style>.kicker{background:#ff8800}</style></head><body>'+deck.slides.map((s,i)=>'<section class="slide photo"><div class="photo-bg" style="background:#123"></div><div class="count">'+(i+1)+'/'+deck.slides.length+'</div><h1>'+s.headline+'</h1><p>'+s.body+'</p></section>').join('')+'</body></html>';
  result=deck; break;
 }
 case 'save_slide_pictures':result=args.relPath.replace('.html','-pictures');break;
 case 'read_photo_slides_html':result=fileContent[args.relPath] || '<!doctype html><html><body><h1>Photo Slides</h1></body></html>';break;
 case 'generate_photo_slides_text':result=[{kind:'cover',headline:'Weekend in Porvoo',body:'Four stops worth the trip.'},{kind:'photo',headline:'Old town bridge',body:'Morning coffee by the river.'},{kind:'closing',headline:'Save for later',body:'Easy day trip from Helsinki.'}];break;
 case 'run_document_check': {
  if (window.__test.holdDocumentCheck) {
   window.__test.holdDocumentCheck = false;
   return new Promise(resolve => { window.__test.documentCheck = {id:args.runId, stop:() => resolve(null)}; });
  }
  const failFirst = window.__test.failDocumentCheck;
  window.__test.failDocumentCheck = false;
  const replies = {
   yes_no: {answer:'Yes', confidence:0.94, evidence:'Amount due: 68 EUR', unsure:false, part:2},
   scale: {answer:'Within a few weeks', confidence:0.58, evidence:'Due by Friday.', unsure:true, part:3},
   choice: {answer:'Unsure', confidence:0, reason:'No answer with a matching source quote was found.', unsure:true, part:null},
  };
  result = args.documents.map((doc, index) => {
   const error = doc.image_only
    ? 'No text was extracted from this photo. Paste its text or add a text-based file.'
    : failFirst && index === 0
    ? 'This request is too large for the model’s context window. Try shortening it or increasing the context size in Models.'
    : null;
   return {document_id:doc.id, document_name:doc.name, truncated:doc.truncated, error,
    answers:error ? [] : args.questions.map(q => ({question_id:q.id, total_parts:3, ...replies[q.kind]}))};
  });
  break;
 }
 case 'stop_document_check': {
  const run = window.__test.documentCheck;
  if (!run || run.id !== args.runId) { result=false; break; }
  run.stop(); window.__test.documentCheck=null; result=true; break;
 }
 case 'export_document_check_csv':result='document-check-results.csv';break;
 case 'get_runtime_status':result=runtime;break;
 case 'pick_documents': {
  if (window.__test.pickPhotosForCheck) {
   window.__test.pickPhotosForCheck = false;
   result={documents:[
    {id:'image-only',name:'blank.png',kind:'png',text:'(Image pixels attached for vision. No OCR text was extracted.)',image_only:true},
    {id:'photo-with-text',name:'readable.png',kind:'png',text:'Amount due: 68 EUR',image_only:false}
   ],errors:[]};
   break;
  }
  const errors = window.__test.pickWithError ? ['broken.docx: Could not read Word document.'] : [];
  window.__test.pickWithError = false;
  if (window.__test.pickPartialDocument) {
   result={documents:[{id:'partial-check-doc',name:'Long invoice.pdf',kind:'pdf',text:'Amount due: 68 EUR',truncated:true}],errors:['damaged.pdf: Could not read PDF.']};
   break;
  }
  result={documents:[{id:crypto.randomUUID(),name:'brief.txt',kind:'txt',text:'Project Harbor budget is 4800 euros.',truncated:false},{id:crypto.randomUUID(),name:'receipt.png',kind:'png',text:'Total due: 480 EUR',truncated:false,image_data_url:''' + json.dumps(PNG) + r'''}],errors};
  break;
 }
 case 'save_personal_context':cfg.personal_context=args.text;result=null;break;
 case 'save_project':{const old=projects.findIndex(p=>p.id===args.project.id);if(old>=0)projects[old]=args.project;else projects.push(args.project);result=projects;break;}
 case 'get_project':result=projects.find(p=>p.id===args.id);break;
 case 'read_conversation_context': {const s=sessions.find(s=>s.id===args.id);result={id:'conversation-'+s.id,name:'Conversation · '+s.title,kind:'conversation',text:s.messages.map(m=>(m.role==='user'?'You: ':'Keel: ')+m.content).join('\n\n'),truncated:false,image_data_url:null,image_only:false};break;}
 case 'search_threads':result=sessions.filter(s=>(!args.projectId||s.project_id===args.projectId)&&(s.title+' '+s.messages.map(m=>m.content).join(' ')).toLowerCase().includes(args.query.toLowerCase())).map(s=>({...s,message_count:s.messages.length}));break;
 case 'update_thread':{const thread=sessions.find(s=>s.id===args.id);Object.assign(thread,{title:args.title,pinned:args.pinned,project_id:args.projectId});result=thread;break;}
 case 'fork_thread':{const previous=sessions.find(s=>s.id===args.id);const index=previous.messages.findIndex(m=>m.id===args.beforeMessageId);result={...structuredClone(previous),id:crypto.randomUUID(),messages:previous.messages.slice(0,index),staged_edits:[]};sessions.unshift(result);break;}
 case 'delete_session_cmd': {
  const index = sessions.findIndex(session => session.id === args.id);
  const [session] = sessions.splice(index, 1);
  deletedSessions.set(session.id, session);
  result=sessions;
  break;
 }
 case 'restore_thread': {
  sessions.unshift(deletedSessions.get(args.id));
  deletedSessions.delete(args.id);
  result=sessions;
  break;
 }
 case 'list_trashed_threads':result=[];break;
 case 'empty_trash':result=null;break;
 case 'list_library': {
  const project_id=projects[0]?.id || null;
  const source=sessions.find(s=>s.staged_edits.some(e=>e.status==='applied'));
  const origin={conversation_id:source?.id || null,conversation_title:source?.title || null};
  window.__test.libraryConversation=origin.conversation_id;
  result=[
   ...[...new Set(files)].map(path=>({id:path,name:path,path,kind:path.split('.').pop(),workspace_path:'/test/project',project_id,available:true,...origin})),
   ...(window.__photoSlides||[]).map(d=>({id:d.id,name:d.title,path:d.html_path,kind:'slides',workspace_path:d.workspace_path,project_id,available:true})),
   {id:'moved',name:'Moved page',path:'moved.html',kind:'html',workspace_path:'/test/project',project_id,available:false,...origin}
  ];break;
 }
 case 'reveal_library_file':result=null;break;
 case 'get_setup_plan':result={memory_bytes:17179869184,runtime_path:null,runtime_asset:{bytes:20000000},recommended_model:{id:'test',name:'Recommended model',detail:'A balanced local assistant',bytes:1000000000}};break;
 case 'setup_local_ai':runtime={...runtime,state:'running',active_model_id:'test'};result=runtime;break;
 case 'pick_workspace_folder':result=window.__test.cancelPicker ? null : '/test/project';break;
 case 'prepare_sample_workspace':result='/test/Sample Work';break;
 case 'prepare_creation_workspace':result='/test/Creations/Web Pages demo';break;
 case 'set_workspace_folder': {
 const s=sessions.find(s=>s.id===args.sessionId); if(s) s.workspace_path=args.path;
 cfg.recent_workspaces=[args.path];result=args.path;break;}
 case 'start_model':runtime={...runtime,state:'running',active_model_id:args.modelId || 'test'};cfg.external_base_url=null;cfg.external_model_name=null;result=runtime;break;
 case 'auto_start_model':runtime={...runtime,state:'running',active_model_id:'test'};result=runtime;break;
 case 'running_work':result=window.__test.runningWork || [];break;
 case 'stop_runtime':runtime={...runtime,state:'stopped',active_model_id:null};cfg.external_base_url=null;cfg.external_model_name=null;result=runtime;break;
 case 'clear_external_endpoint':runtime={...runtime,state:'stopped',active_model_id:null};cfg.external_base_url=null;cfg.external_model_name=null;result=runtime;break;
 case 'download_catalog_model':window.__test.includeDamaged=false;result=[{id:'test',name:'Test local model',installed:true,damaged:false,quantization:'Q4',bytes:1000000000,detail:'Fast local model',tier:'fast'}];break;
 case 'get_download_queue':result=dlQueueSnap();break;
 case 'enqueue_model_download': {
  const id = args.modelId;
  const names = {'q-alpha':'Alpha 2B','q-beta':'Beta 4B','q-gamma':'Gamma 9B'};
  if (!dlQueue.items.some(i=>i.model_id===id)) {
   const isFirst = !dlQueue.active_model_id && !dlQueue.paused;
   dlQueue.items.push({model_id:id,name:names[id]||id,status:isFirst?'downloading':'queued',downloaded_bytes:0,total_bytes:1000000000,error:null});
   if (isFirst) dlQueue.active_model_id = id;
  }
  result=dlQueueSnap(); emit('keel://download-queue', result); break;
 }
 case 'pause_download_queue': {
  dlQueue.paused = true; dlQueue.active_model_id = null;
  dlQueue.items = dlQueue.items.map(i=>i.status==='downloading'?{...i,status:'paused'}:i);
  result=dlQueueSnap(); emit('keel://download-queue', result); break;
 }
 case 'resume_download_queue': {
  dlQueue.paused = false;
  const next = dlQueue.items.find(i=>i.status==='paused'||i.status==='queued');
  if (next) { next.status='downloading'; dlQueue.active_model_id=next.model_id; }
  result=dlQueueSnap(); emit('keel://download-queue', result); break;
 }
 case 'prioritize_model_download': {
  const idx = dlQueue.items.findIndex(i=>i.model_id===args.modelId);
  const target = dlQueue.active_model_id ? 1 : 0;
  if (idx > target) { const [item] = dlQueue.items.splice(idx, 1); dlQueue.items.splice(target, 0, item); }
  result=dlQueueSnap(); emit('keel://download-queue', result); break;
 }
 case 'cancel_model_download': {
  dlQueue.items = dlQueue.items.filter(i=>i.model_id!==args.modelId);
  if (dlQueue.active_model_id === args.modelId) dlQueue.active_model_id = null;
  result=dlQueueSnap(); emit('keel://download-queue', result); break;
 }
 case 'delete_model':window.__test.includeDamaged=false;result=[{id:'test',name:'Test local model',installed:true,damaged:false,quantization:'Q4',bytes:1000000000,detail:'Fast local model',tier:'fast'}];break;
 case 'pick_model_file':result=null;break;
 case 'set_external_endpoint':if(!String(args.baseUrl||'').match(/127\.0\.0\.1|localhost|\[::1\]/i) && !args.confirmRemote) throw new Error('This server is not on this computer.');cfg.external_base_url=args.baseUrl;cfg.external_model_name=args.modelName || null;runtime={state:'external',active_model_id:null,base_url:args.baseUrl};result=runtime;break;
 case 'connect_image_server':cfg.image_endpoint=args.endpoint;result=['Local checkpoint'];break;
 case 'disconnect_image_server':cfg.image_endpoint=null;result=null;break;
 case 'read_workspace_png':result=''' + json.dumps(PNG) + r''';break;
 case 'read_workspace_image':result=''' + json.dumps(PNG) + r''';break;
 case 'read_workspace_document':case 'preview_word_draft':result='# Offer\n\n| Work | Price |\n| --- | --- |\n| Roof | 100 |';break;
 case 'read_workspace_file_raw':result=fileContent[args.relPath] || '# Local document';break;
 case 'send_message': {
 const s=sessions.find(s=>s.id===args.input.session_id);
 s.messages.push({id:'u'+Date.now(),role:'user',content:args.input.prompt,attachments:args.input.attachments || []});
 if (window.__test.holdDesktopTurn) {
  s.title=args.input.prompt;
  return new Promise(resolve=>{
   window.__test.finishDesktopTurn=()=>{
    s.messages.push({id:'stopped',role:'assistant',content:'Part of your answer.',tool_calls:[],status:'stopped'});
    resolve(s);
   };
   emit('keel://agent-event',{type:'approval_required',id:'review-current-run',summary:'Check the weather',tool:'web_search',arguments:{query:'weather forecast'}});
  });
 }
 if (window.__test.acpCli && s.app_preset==='code') {
  // Same AgentEvent sequence Desktop emits while driving `keel --acp`:
  // session/update thought -> tool_call -> session/request_permission ->
  // diff + tool result -> message chunks, then Stop -> session/cancel.
  s.title=args.input.prompt;
  return new Promise(resolve=>{
   window.__test.acp={resolve,session:s};
   emit('keel://agent-event',{type:'thinking_delta',text:'Read calc.py before editing.'});
   emit('keel://agent-event',{type:'tool_call_start',name:'edit_file',arguments:{path:'calc.py',old:'return a - b',new:'return a + b'}});
   emit('keel://agent-event',{type:'approval_required',id:'perm-1',tool:'edit_file',summary:'Change calc.py',arguments:{path:'calc.py',old:'    return a - b',new:'    return a + b'}});
  });
 }
 let tool_calls=[];
 if(s.app_preset!=='chat') {
 const edit={id:crypto.randomUUID(),path:'brief.md',summary:'Create brief.md',diff:'--- brief.md\n+++ brief.md\n+# Brief',new_content:'# Brief',added_lines:1,removed_lines:0,status:'pending'};
 if (s.app_preset==='websites') {
  Object.assign(edit,{path:'index.html',summary:'Create index.html',diff:'--- /dev/null\n+++ index.html\n+<h1>Moon Bean</h1>',new_content:'<!doctype html><h1>Moon Bean</h1><button onclick="this.textContent=&quot;Sold out&quot;">Open</button>'});
  // What small models really write: the script runs before the button exists.
  if (args.input.prompt.includes('broken')) edit.new_content='<!doctype html><html><head><title>Bad</title></head><body><h1>Bad Bean</h1><script>document.querySelector("#next").onclick=()=>{}<\/script><button id="next">Next</button></body></html>';
 }
 const prior = s.staged_edits.find(e=>e.path===edit.path && e.status==='pending');
 if (prior) prior.status='discarded';
 s.staged_edits.push(edit);
 tool_calls=[{name:'create_file',arguments:{path:edit.path},result:'Staged for review',edit_id:edit.id,is_error:false}];
 emit('keel://agent-event',{type:'staged_edit_added',edit});
 }
 s.messages.push({id:'a'+Date.now(),role:'assistant',content:'Ready to help.',tool_calls});s.title=args.input.prompt;
 result=s;break;}
 case 'stop_generation':
  window.__test.finishDesktopTurn?.();
  if (window.__test.acp) { // Desktop sends session/cancel; the CLI answers stopReason "cancelled".
   const {resolve,session}=window.__test.acp; window.__test.acp=null; window.__test.acpCancelled=true;
   session.messages.push({id:'acp-stopped',role:'assistant',content:'Fixed add(). Now running',tool_calls:[],status:'failed'});
   resolve(session);
  }
  result=null;break;
 case 'save_customize_settings': cfg={...cfg,...args.update}; result=cfg; break;
 case 'respond_approval':
  if (window.__test.acp && args.id==='perm-1') {
   window.__test.acpDecision=args.decision;
   const edit={id:'acp-edit-1',kind:'edit',path:'calc.py',summary:'Keel CLI edit · calc.py',diff:'--- a/calc.py\n+++ b/calc.py\n@@ -1,2 +1,2 @@\n def add(a, b):\n-    return a - b\n+    return a + b\n',added_lines:1,removed_lines:1,status:'applied'};
   window.__test.acp.session.staged_edits.push(edit);
   emit('keel://agent-event',{type:'staged_edit_added',edit});
   emit('keel://agent-event',{type:'tool_call_result',name:'edit_file',result:'edited calc.py',is_error:false,edit_id:'acp-edit-1'});
   emit('keel://agent-event',{type:'subagent_start',label:'researcher: verify calc.py'});
   emit('keel://agent-event',{type:'content_delta',text:'Fixed add(). Now running'});
  }
  result=null;break;
 case 'apply_staged_edit_cmd': {const s=sessions.find(s=>s.id===args.sessionId);const edit=s.staged_edits.find(e=>e.id===args.editId);edit.status='applied';files.push(edit.path);fileContent[edit.path]=edit.new_content;result=s;break;}
 case 'undo_staged_edit_cmd': {const s=window.__test.acp?.session?.id===args.sessionId?window.__test.acp.session:sessions.find(s=>s.id===args.sessionId);const edit=s.staged_edits.find(e=>e.id===args.editId);edit.status='reverted';result=JSON.parse(JSON.stringify(s));break;}
 case 'create_code_worktree': {const s=sessions.find(s=>s.id===args.sessionId);s.code_checkout={original:s.workspace_path,isolated:'/test/worktrees/'+s.id,base:'deadbeef12345678'};s.applied_code_patch=null;s.last_code_test=null;result=s;break;}
 case 'review_code_worktree': {result={paths:['calc.py','test_calc.py'],diff:'--- a/calc.py\n+++ b/calc.py\n@@ -1 +1 @@\n-return a - b\n+return a + b\n'};break;}
 case 'run_code_test': {const s=sessions.find(s=>s.id===args.sessionId);const pass=!args.command.includes('fail');s.last_code_test={command:args.command,exit_code:pass?0:1,output:pass?'2 passed':'1 failed',passed:pass};result=s;break;}
 case 'apply_code_worktree': {const s=sessions.find(s=>s.id===args.sessionId);s.applied_code_patch=args.patch;result=s;break;}
 case 'undo_code_worktree': {const s=sessions.find(s=>s.id===args.sessionId);s.applied_code_patch=null;result=s;break;}
 case 'remove_code_worktree': {const s=sessions.find(s=>s.id===args.sessionId);s.code_checkout=null;s.applied_code_patch=null;s.last_code_test=null;result=s;break;}
 case 'inspect_publish_status': {result={repo_root:'/test/project',branch:'main',head:'abc1234',dirty_files:['brief.md'],remote_name:'origin',remote_url:'https://github.com/example/repo.git',gh_available:true,gh_authenticated:true};break;}
 case 'publish_code_changes': {result={branch:args.plan.branch_name,commit_sha:'def5678',pushed:args.plan.push_remote,pr_url:args.plan.open_pr?'https://github.com/example/repo/pull/99':null,next_command:null};break;}
 case 'start_image_job': {
 const job={id:crypto.randomUUID(),request:args.request,workspace_path:args.workspacePath,status:'running',artifact_path:null,created_at:Date.now()/1000};jobs.unshift(job);result=job;
 setTimeout(()=>{job.status='succeeded';job.artifact_path='assets/keel-test.png';files.push(job.artifact_path);emit('keel://image-job',job);},250);break;}
 case 'voice_status': result=window.__test.voice; break;
 case 'pictures_status': result={...(window.__test.pictures ||= {available:true,installed:false,bytes:5256092039})}; break;
 case 'install_pictures':
  result=await new Promise((done)=>{window.__test.picturesDownload=(installed)=>{window.__test.pictures.installed=installed;done({...window.__test.pictures});};});break;
 case 'remove_pictures': window.__test.pictures.installed=false; result={...window.__test.pictures}; break;
 case 'install_voice':
  result=await new Promise((done,fail)=>{window.__test.voiceDownload={done:(installed)=>{window.__test.voice.installed=installed;done({...window.__test.voice});},fail};});break;
 case 'cancel_tool_download': window.__test.picturesDownload ? window.__test.picturesDownload(false) : window.__test.voiceDownload.done(false); break;
 case 'remove_voice': window.__test.voice.installed=false; result={...window.__test.voice}; break;
 case 'speak_reply': result='data:audio/wav;base64,'+btoa('RIFF\x2c\x0c\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x08\x0c\0\0'+'\0'.repeat(3080)); break;
 case 'list_audio_packs': result=window.__audioPacks || (window.__audioPacks=[
  {id:'stt-demo-fixture',capability:'stt',display_name:'Speech to text · Demo fixture (checksummed)',min_vram_mib:0,runner_kind:'audio_stt',download_url:'https://example.test/demo-stt.weights',sha256:'b3bbdb816ceaf3dccff5669d4e6fe361cdd92ccac7fc027e1015e204262d883e',file_name:'demo-stt.weights',bytes:43,installed:false,runner_path:null},
  {id:'stt-whisper-tiny-q5',capability:'stt',display_name:'Speech to text · Whisper tiny q5_1',min_vram_mib:512,runner_kind:'audio_stt',download_url:'https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-tiny-q5_1.bin',sha256:'818710568da3ca15689e31a743197b520007872ff9576237bda97bd1b469c3d7',file_name:'ggml-tiny-q5_1.bin',bytes:32152673,installed:false,runner_path:null},
  {id:'stt-whisper-base',capability:'stt',display_name:'Speech to text · Whisper base (use your own file)',min_vram_mib:1024,runner_kind:'audio_stt',download_url:'keel-pack:unpinned/stt-whisper-base',sha256:null,file_name:null,bytes:0,installed:false,runner_path:null},
  {id:'tts-local-en',capability:'tts',display_name:'Text to speech · English (use your own program)',min_vram_mib:512,runner_kind:'audio_tts',download_url:null,sha256:null,file_name:null,bytes:0,installed:false,runner_path:null}
 ]);break;
 case 'register_audio_pack_runner': {
  const packs=window.__audioPacks || [];
  const pack=packs.find(p=>p.id===args.packId); if(!pack) throw new Error('Unknown audio pack');
  pack.installed=true; pack.runner_path=args.command; result=structuredClone(pack); break;
 }
 case 'register_whisper_cpp_runner': {
  const packs=window.__audioPacks || [];
  const pack=packs.find(p=>p.id===args.packId); if(!pack) throw new Error('Unknown audio pack');
  if(!args.model && !pack.installed) throw new Error('Download this pack’s model or provide a local model file.');
  pack.installed=true; pack.runner_path=args.command; result=structuredClone(pack); break;
 }
 case 'download_audio_pack': {
  const packs=window.__audioPacks || [];
  const pack=packs.find(p=>p.id===args.packId); if(!pack) throw new Error('Unknown audio pack');
  if(!pack.sha256 || !pack.download_url || String(pack.download_url).startsWith('keel-pack:unpinned/')) throw new Error("Pack download is not pinned yet (need http(s) URL + sha256 + file_name).");
  pack.installed=true; result=structuredClone(pack); break;
 }
 case 'remove_audio_pack': {
  const packs=window.__audioPacks || [];
  const pack=packs.find(p=>p.id===args.packId); if(!pack) throw new Error('Unknown audio pack');
  pack.installed=false; pack.runner_path=null; result=null; break;
 }
 case 'list_audio_artifacts': result=window.__audioArtifacts || (window.__audioArtifacts=[]); break;
 case 'clear_audio_artifacts': window.__audioArtifacts=[]; result=null; break;
 case 'prepare_audio_pack_vram': result={status:'already_free',reason:'smoke',capability_id:'stt-whisper-base',usable_free_mib:0,runtime:{state:'stopped'}};break;
 case 'prepare_pack_vram': result={status:'already_free',reason:'smoke',capability_id:'demo.capability',usable_free_mib:0,runtime:{state:'stopped'}};break;
 case 'pick_audio_file': result=window.__test?.cancelAudioPicker ? null : '/test/clip.wav'; break;
 case 'register_piper_runner': {
  const packs=window.__audioPacks || [];
  const pack=packs.find(p=>p.id===args.packId); if(!pack) throw new Error('Unknown audio pack');
  if(!args.model) throw new Error('Provide a Piper ONNX model path.');
  pack.installed=true; pack.runner_path=args.command; result=structuredClone(pack); break;
 }
 case 'run_audio_stt': {
  const packs=window.__audioPacks || [];
  if(!packs.some(p=>p.capability==='stt'&&p.installed&&p.runner_path)) throw new Error('No local runner is registered for speech-to-text.');
  const text='Hello from smoke STT.';
  window.__audioArtifacts = window.__audioArtifacts || [];
  window.__audioArtifacts.unshift({kind:'stt_transcript',path:'/test/data/audio-artifacts/smoke-stt.txt',created_at:Date.now()/1000,text_preview:text});
  result=text; break;
 }
 case 'run_audio_tts': {
  const packs=window.__audioPacks || [];
  if(!packs.some(p=>p.capability==='tts'&&p.installed&&p.runner_path)) throw new Error('No local runner is registered for text-to-speech.');
  const out='/test/data/audio-try/try-tts.wav';
  window.__audioArtifacts = window.__audioArtifacts || [];
  window.__audioArtifacts.unshift({kind:'tts_output',path:out,created_at:Date.now()/1000,text_preview:args.text||''});
  result=out; break;
 }
 case 'open_external_link': case 'prepare_print': result=null;break;
 case 'list_accounts': result=[{account:'github',title:'GitHub',name:window.__github||null},{account:'gmail',title:'Gmail',name:window.__gmail||null}];break;
 case 'connect_gmail':
  if (!args.clientFile.includes('installed')) throw 'That is not the file from Google. Choose the one you downloaded.';
  window.__gmail='me@example.com';result=[{account:'gmail',title:'Gmail',name:window.__gmail}];break;
 case 'connect_github':
  if (!args.key.startsWith('github_pat_')) throw 'Use a fine-grained key. It starts with github_pat_ and can be limited to reading.';
  window.__github='test-user';result=[{account:'github',title:'GitHub',name:'test-user'}];break;
 case 'get_search_service': if (window.__search==='damaged') throw 'The saved search key is damaged.'; result=window.__search||'free';break;
 case 'save_search_key':
  if (args.key==='wrong') throw 'The search did not run. Brave did not accept the request or the key.';
  result=window.__search=args.service;break;
 case 'remove_search_key': result=window.__search='free';break;
 case 'disconnect_account': window.__github=null;result=[{account:'github',title:'GitHub',name:null}];break;
 case 'list_host_schedules': result=(window.__jobs ||= []);break;
 case 'save_host_schedule': {
  const now=Math.floor(Date.now()/1000);
  const old=window.__jobs.find(j=>j.id===args.id);
  result={id:crypto.randomUUID(),enabled:true,runs:[],pending_approvals:[],pending_edits:0,last_thread_id:null,next_run_at:now+3600,...old,...args.input};
  window.__jobs=old ? window.__jobs.map(j=>j.id===args.id?result:j) : [...window.__jobs,result];break;
 }
 case 'set_host_schedule_enabled': window.__jobs.find(j=>j.id===args.id).enabled=args.enabled;result=null;break;
 case 'delete_host_schedule': window.__jobs=window.__jobs.filter(j=>j.id!==args.id);result=true;break;
 case 'trigger_host_schedule': {
  const job=window.__jobs.find(j=>j.id===args.id);
  job.last_thread_id='job-thread';
  job.runs=[{id:`run-${Date.now()}`,thread_id:'job-thread',status:'running',started_at:Math.floor(Date.now()/1000)}];
  job.pending_approvals=[{id:'ask-1',tool:'web_search',summary:'Search the web for: `Turku news`',arguments_json:'{}'}];
  result='job-thread';break;
 }
 case 'respond_host_approval': {
  const job=window.__jobs[0];
  job.pending_approvals=[];
  job.runs=[{...job.runs[0],status:'done',finished_at:Math.floor(Date.now()/1000),summary:'**Two things** today:\n\n- The invoice from Kone is due Friday\n- Nothing else is new'}];
  result=null;break;
 }
 default: throw new Error('Unexpected command '+cmd);
 }
 return structuredClone(result);
}}};
window.__test.sessions = sessions;
})();'''


FIRST_RUN_LAYER = r'''(() => {
if (window.top !== window.self) return;
const t = window.__test, core = window.__TAURI__.core, base = core.invoke;
const big = {id:'bonsai-9b',name:'Bonsai 2 · 9B',detail:'Recommended everyday agent model.',bytes:2556640128};
const fast = {id:'bonsai-4b',name:'Bonsai 2 · 4B',detail:'Fast local starter model.',bytes:1212103520};
core.invoke = async (cmd,args={}) => {
 if (cmd==='get_bootstrap_state') { const r=await base(cmd,args); if(t.firstRun && !t.setupDone) r.models.forEach(m=>m.installed=false); return r; }
 if (cmd==='get_setup_plan') { t.calls.push({cmd,args}); return {memory_bytes:17179869184,platform:'test',runtime_path:null,runtime_asset:{bytes:20000000},recommended_model:big,fast_model:fast,context_size:8192}; }
 if (cmd==='pause_local_setup') { t.calls.push({cmd,args}); t.failSetup('Setup download paused'); return true; }
 if (cmd==='setup_local_ai') {
  t.calls.push({cmd,args}); t.emit('keel://setup-stage','runner');
  return new Promise((resolve,reject) => { t.finishSetup=async()=>{ t.setupDone=true; resolve(await base('setup_local_ai',args)); }; t.failSetup=(message)=>reject(message); });
 }
 if ((cmd==='start_model' || cmd==='auto_start_model') && t.holdStart) {
  t.calls.push({cmd,args});
  return new Promise((resolve) => { t.releaseStart=async()=>{ resolve(await base(cmd,args)); }; });
 }
 return base(cmd,args);
};
})();'''

def mock_for(first_run=False, hold_start=False):
    script = MOCK
    if first_run:
        script = script.replace("localStorage.setItem('keel_welcome_done', '1');", "")
    return script + FIRST_RUN_LAYER + f"if(window.__test){{window.__test.firstRun={'true' if first_run else 'false'};window.__test.holdStart={'true' if hold_start else 'false'};}}"

async def new_page(browser, port, **options):
    page = await browser.new_page(viewport={'width':1440,'height':1000})
    page.errors=[]
    page.on('pageerror', lambda e:page.errors.append(str(e)))
    await page.add_init_script(mock_for(**options))
    page.set_default_timeout(10000)
    await page.goto(f'http://127.0.0.1:{port}')
    return page

async def click_until(button, worked):
    """Click again if nothing happened. For a moment after a preview frame
    appears or moves, the browser still sends clicks to its old place."""
    for _ in range(5):
        await button.click()
        for _ in range(10):
            if await worked():
                return
            await asyncio.sleep(0.1)
    raise AssertionError('five clicks had no effect')

async def open_apps_at_minimum_size(browser, port):
    page = await new_page(browser, port)
    await page.set_viewport_size({'width': 880, 'height': 600})
    await page.locator('[data-view=tools]').click()
    for tool, title in [
        ('decide', 'Check Documents'),
        ('video', 'Short Videos'),
        ('carousels', 'Photo Slides'),
        ('images', 'Make Pictures'),
    ]:
        await page.locator(f'#tool-{tool}-open').press('Enter')
        workspace = page.get_by_role('region', name=title, exact=True)
        await workspace.wait_for()
        await page.wait_for_function("document.activeElement.id === 'app-workspace'")
        heading = await workspace.get_by_role('heading', name=title, exact=True).bounding_box()
        assert 48 <= heading['y'] < 180, (title, heading)
        if tool == 'decide':
            await page.screenshot(path=str(OUTPUT / 'apps-open-documents-compact.png'))
        # The app has the page to itself; going back lands on its card.
        assert await page.locator('[data-open-preset]').count() == 0
        await page.locator('#apps-back').click()
        assert await page.evaluate('document.activeElement.id') == f'tool-{tool}-open'
    assert not page.errors, page.errors
    await page.close()

async def first_run(browser, port):
    """A brand-new person: welcome, one-click setup, live progress, a question asked while waiting, and a failed download."""
    page = await new_page(browser, port, first_run=True)
    await page.locator('#welcome-start').wait_for()
    overlay = await page.locator('#welcome-overlay').inner_text()
    assert 'Your own private AI.' in overlay, overlay
    # Enter starts setup, but the ring only shows once somebody uses the keyboard.
    ring = "getComputedStyle(document.querySelector('#welcome-start')).outlineStyle"
    assert await page.evaluate("document.activeElement.id") == 'welcome-start'
    assert await page.evaluate(ring) == 'none'
    await page.screenshot(path=str(OUTPUT / 'first-run-welcome.png'))
    await page.keyboard.press('Tab')
    await page.keyboard.press('Shift+Tab')
    assert await page.evaluate(ring) == 'solid'
    for jargon in ('llama.cpp','MCP','sandbox','Metal','CUDA','stdio'):
        assert jargon not in overlay, jargon
    # The lighter download is one click away and is what gets installed when chosen.
    await page.locator('#welcome-size').click()
    await page.get_by_text('Use the smarter one instead', exact=False).wait_for()
    await page.locator('#welcome-start').click()
    await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='setup_local_ai'&&c.args.modelId==='bonsai-4b')")
    await page.locator('#welcome-bar').wait_for()
    # Live numbers: percent, speed and time left.
    await page.evaluate("window.__test.emit('keel://download-progress',{model_id:'runtime',downloaded_bytes:20000000,total_bytes:20000000,done:true})")
    await page.evaluate("window.__test.emit('keel://setup-stage','model')")
    await page.evaluate("window.__test.emit('keel://download-progress',{model_id:'bonsai-4b',downloaded_bytes:100000000,total_bytes:1212103520,done:false})")
    await page.wait_for_timeout(1300)
    await page.evaluate("window.__test.emit('keel://download-progress',{model_id:'bonsai-4b',downloaded_bytes:400000000,total_bytes:1212103520,done:false})")
    await page.wait_for_function("document.querySelector('#welcome-meter').textContent.includes('/s') && document.querySelector('#welcome-meter').textContent.includes('left')")
    meter = await page.locator('#welcome-meter').inner_text()
    pct = await page.locator('#welcome-pct').inner_text()
    assert pct.endswith('%') and 0 < int(pct[:-1]) < 100, pct
    assert 'of' in meter, meter
    await page.screenshot(path=str(OUTPUT / 'first-run-downloading.png'))
    # Boredom escape hatch: ask a question now; it is sent the moment the AI is ready.
    await page.locator('[data-chip="0"]').click()
    await page.locator('#welcome-overlay').wait_for(state='hidden')
    await page.get_by_text('Your message sends as soon as your AI is ready', exact=True).wait_for()
    assert await page.locator('#prompt-input').input_value() != ''
    assert not await page.evaluate("window.__test.calls.some(c=>c.cmd==='send_message')")
    await page.locator('.sidebar-runtime-state').get_by_text('Setting up', exact=False).wait_for()
    await page.screenshot(path=str(OUTPUT / 'first-run-waiting.png'))
    await page.evaluate("window.__test.finishSetup()")
    await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='send_message')")
    await page.get_by_text('Ready to help.', exact=True).wait_for()
    assert await page.evaluate("localStorage.getItem('keel_welcome_done')") == '1'
    assert not page.errors, page.errors
    await page.close()

    # A failed download explains itself in plain words and can be retried.
    page = await new_page(browser, port, first_run=True)
    await page.locator('#welcome-start').click()
    await page.locator('#welcome-bar').wait_for()
    await page.evaluate("window.__test.failSetup('error sending request for url (https://huggingface.co/x)')")
    await page.locator('#welcome-retry').wait_for()
    text = await page.locator('#welcome-overlay').inner_text()
    assert "couldn't reach the download server" in text and 'huggingface' not in text.split('Technical details')[0], text
    await page.screenshot(path=str(OUTPUT / 'first-run-error.png'))
    await page.locator('#welcome-retry').click()
    await page.wait_for_function("window.__test.calls.filter(c=>c.cmd==='setup_local_ai').length===2")
    await page.evaluate("window.__test.finishSetup()")
    await page.locator('#welcome-overlay').wait_for(state='hidden')
    await page.get_by_role('heading', name='What do you want to make?').wait_for()
    await page.screenshot(path=str(OUTPUT / 'first-run-apps.png'))
    await page.get_by_role('button', name='Start Web Pages').click()
    await page.locator('#empty-create-folder').wait_for()
    box = await page.locator('#prompt-input').bounding_box()
    assert box['height'] >= 20, f'the message box is squashed after starting an app: {box}'
    await page.locator('[data-starter]').first.click()
    await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='set_workspace_folder'&&c.args.path==='/test/Creations/Web Pages demo')")
    assert await page.locator('#prompt-input').input_value() == 'Help me get started'
    assert not await page.evaluate("window.__test.calls.some(c=>['pick_workspace_folder','send_message'].includes(c.cmd))")
    # A click on the edge of the box types there too.
    await page.evaluate('document.activeElement.blur()')
    edge = await page.locator('.composer-box').bounding_box()
    await page.mouse.click(edge['x'] + edge['width'] / 2, edge['y'] + 5)
    assert await page.evaluate('document.activeElement.id') == 'prompt-input'
    await page.locator('#prompt-input').fill('Make a moon cafe page')
    await page.screenshot(path=str(OUTPUT / 'first-run-creation.png'))
    await page.locator('#send-btn').click()
    await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='send_message'&&c.args.input.prompt==='Make a moon cafe page'&&c.args.input.workspace_path==='/test/Creations/Web Pages demo')")
    await page.get_by_role('button', name='Save page', exact=True).wait_for()
    draft = page.frame_locator('.viewer-iframe')
    await draft.get_by_role('heading', name='Moon Bean', exact=True).wait_for()
    await click_until(draft.get_by_role('button', name='Open', exact=True),
                      draft.get_by_role('button', name='Sold out', exact=True).is_visible)
    assert await page.get_by_role('button', name='Export HTML', exact=True).count() == 0
    assert not await page.evaluate("window.__test.calls.some(c=>c.cmd==='apply_staged_edit_cmd')")
    await page.screenshot(path=str(OUTPUT / 'first-run-interactive-draft.png'))
    await page.get_by_role('button', name='Save page', exact=True).click()
    await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='apply_staged_edit_cmd')")
    await page.get_by_role('button', name='Export HTML', exact=True).wait_for()
    assert await page.locator('.page-error-bar').count() == 0, 'a working page is reported as broken'
    assert not page.errors, page.errors
    # A page whose script crashes says so, and offers a fix the user still has to send.
    await page.locator('#prompt-input').fill('Make a broken page')
    await page.locator('#send-btn').click()
    await draft.get_by_role('heading', name='Bad Bean', exact=True).wait_for()
    await click_until(page.locator('.page-error-bar').get_by_role('button', name='Ask Keel to fix it', exact=True),
                      page.locator('#prompt-input').input_value)
    asked = await page.locator('#prompt-input').input_value()
    assert 'index.html' in asked and 'null' in asked, asked
    sent = await page.evaluate("window.__test.calls.filter(c=>c.cmd==='send_message').length")
    assert sent == 2, sent
    await page.screenshot(path=str(OUTPUT / 'broken-page-notice.png'))
    await page.close()

    # Skipping opens Apps. Chat still offers setup and the welcome stays dismissed on restart.
    page = await new_page(browser, port, first_run=True)
    await page.locator('#welcome-skip').click()
    await page.locator('#welcome-overlay').wait_for(state='hidden')
    await page.get_by_role('heading', name='What do you want to make?').wait_for()
    await page.locator('.mode-nav-item[data-view="chat"]').click()
    await page.locator('#chat-setup-btn').get_by_text('Set up my AI', exact=True).wait_for()
    await page.reload()
    await page.get_by_role('heading', name='What can I help with?', exact=True).wait_for()
    assert await page.locator('#welcome-overlay').is_hidden()
    assert not page.errors, page.errors
    await page.close()

async def second_launch(browser, port):
    """The model stays off until a message is sent, and that message is not lost while it wakes."""
    page = await new_page(browser, port, hold_start=True)
    await page.locator('#model-pill-label').get_by_text('Start your AI', exact=False).wait_for()
    assert not await page.evaluate("window.__test.calls.some(c=>c.cmd==='auto_start_model')")
    await page.locator('#prompt-input').fill('Hello early Keel')
    await page.locator('#send-btn').click()
    await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='auto_start_model')")
    await page.locator('#model-pill-label').get_by_text('Waking up your AI', exact=False).wait_for()
    await page.get_by_text('Your message sends as soon as your AI is ready', exact=True).wait_for()
    assert not await page.evaluate("window.__test.calls.some(c=>c.cmd==='send_message')")
    await page.screenshot(path=str(OUTPUT / 'second-launch-waking.png'))
    await page.evaluate("window.__test.releaseStart()")
    await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='send_message'&&c.args.input.prompt==='Hello early Keel')")
    await page.get_by_text('Ready to help.', exact=True).wait_for()
    assert not page.errors, page.errors
    await page.close()

async def side_panel(browser, port):
    """The panel shows the file Keel just made, and never a file that loaded too late."""
    page = await new_page(browser, port)
    await page.locator('.mode-nav-item[data-view="work"]').click()
    await page.locator('#prompt-input').fill('Write a brief')
    await page.locator('#send-btn').click()
    await page.get_by_role('button', name='Save file', exact=True).wait_for()
    await page.locator('#viewer-content').get_by_role('heading', name='Brief', exact=True).wait_for()
    assert await page.locator('#viewer-file-select').input_value() == 'brief.md'
    await page.screenshot(path=str(OUTPUT / 'work-new-file-panel.png'))
    await page.get_by_role('button', name='Save file', exact=True).click()
    await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='apply_staged_edit_cmd')")
    # The first file answers last. The panel must keep the second one.
    await page.evaluate("""() => {
      const core = window.__TAURI__.core, base = core.invoke; let reads = 0;
      core.invoke = async (cmd, args) => {
        if (cmd !== 'read_workspace_file_raw') return base(cmd, args);
        const slow = ++reads === 1;
        await new Promise((done) => setTimeout(done, slow ? 400 : 20));
        if (slow) window.__slowReadDone = true;
        return slow ? '# Opened first' : '# Opened last';
      };
      const select = document.getElementById('viewer-file-select');
      select.onchange(); select.onchange();
    }""")
    await page.wait_for_function("window.__slowReadDone === true")
    await page.wait_for_timeout(50)
    assert await page.locator('#viewer-content').inner_text() == 'Opened last'
    assert not page.errors, page.errors
    await page.close()

async def keelbot_jobs(browser, port):
    page = await new_page(browser, port)
    await page.locator('[data-view=keelbot]').click()
    view = page.locator('#view-keelbot')
    await view.get_by_text('No jobs yet', exact=True).wait_for()
    await page.screenshot(path=str(OUTPUT / 'keelbot-empty.png'))
    await view.get_by_role('button', name='New job').click()
    await view.get_by_role('button', name='Add job').click()
    await view.get_by_text('Write what the job should do.', exact=True).wait_for()
    await view.locator('[name=prompt]').fill('Tell me <b>what is new</b>')
    await view.locator('[name=name]').fill('Morning check')
    await view.locator('[name=time]').fill('8.05')
    # Changing a choice redraws the form and must keep what was typed.
    await view.locator('[name=when]').select_option('weekdays')
    assert await view.locator('[name=name]').input_value() == 'Morning check'
    await page.screenshot(path=str(OUTPUT / 'keelbot-form.png'))
    await view.get_by_role('button', name='Add job').click()
    await view.get_by_text('Weekdays at 08:05').wait_for()
    await view.get_by_role('button', name='Run now').click()
    await view.get_by_text('One job needs you', exact=True).wait_for()
    assert await page.locator('#keelbot-dot').is_visible()
    await page.screenshot(path=str(OUTPUT / 'keelbot-needs-you.png'))
    await view.get_by_role('button', name='Allow once').click()
    await view.get_by_text('The invoice from Kone is due Friday').wait_for()
    assert not await page.locator('#keelbot-dot').is_visible()
    await page.screenshot(path=str(OUTPUT / 'keelbot-result.png'))
    # The same job again: still one card, with the older run folded away under it.
    await page.evaluate("window.__jobs[0].runs.push({id:'old-1',thread_id:'job-thread',status:'done',summary:'Older answer',started_at:1,finished_at:2},{id:'old-2',thread_id:'job-thread',status:'error',error:'No connection',started_at:1,finished_at:1})")
    earlier = view.locator('.keelbot-earlier')
    await earlier.get_by_text('2 earlier runs · 1 did not finish', exact=True).wait_for()
    assert await view.locator('.keelbot-result:visible').count() == 1
    await earlier.locator('summary').first.click()
    await earlier.get_by_text('Morning check').first.wait_for()
    assert await view.locator('.keelbot-result:visible').count() == 3
    await page.screenshot(path=str(OUTPUT / 'keelbot-earlier.png'))
    await view.get_by_role('button', name='Change', exact=True).click()
    assert await view.locator('[name=time]').input_value() == '08:05'
    await view.get_by_role('button', name='Cancel').click()
    await view.get_by_role('button', name='Pause').click()
    await view.get_by_text('All jobs are paused', exact=True).wait_for()
    await view.get_by_role('button', name='Delete').click()
    await page.get_by_role('button', name='Cancel', exact=True).click()
    await view.get_by_role('button', name='Delete').click()
    await page.get_by_role('button', name='Delete job', exact=True).click()
    await view.get_by_text('No jobs yet', exact=True).wait_for()
    assert not page.errors, page.errors
    await page.close()

async def keelbot_schedules(browser, port):
    page = await new_page(browser, port)
    await page.locator('[data-view=keelbot]').click()
    view = page.locator('#view-keelbot')
    await view.get_by_role('button', name='New job').click()
    await view.locator('[name=prompt]').fill('Tell me what is new')
    when = view.locator('[name=when]')
    # Watching needs a folder to watch.
    assert await when.locator('[value=change]').count() == 0
    await when.select_option('days')
    await view.get_by_role('button', name='Add job').click()
    await view.get_by_text('Choose at least one day.', exact=True).wait_for()
    await view.get_by_label('Mon', exact=True).check()
    await view.get_by_label('Thu', exact=True).check()
    await view.locator('[name=where]').select_option('folder')
    assert await view.get_by_label('Thu', exact=True).is_checked()
    await page.screenshot(path=str(OUTPUT / 'keelbot-days.png'))
    await view.get_by_role('button', name='Choose folder').click()
    await view.get_by_role('button', name='Change folder').wait_for()
    await view.get_by_role('button', name='Add job').click()
    await view.get_by_text('Mon and Thu at 08:05', exact=False).wait_for()
    # Changing the job keeps its days.
    await view.get_by_role('button', name='Change', exact=True).click()
    assert await view.get_by_label('Mon', exact=True).is_checked()
    await when.select_option('change')
    await page.screenshot(path=str(OUTPUT / 'keelbot-watch.png'))
    await view.get_by_role('button', name='Save changes').click()
    await view.get_by_text('When the folder changes', exact=False).wait_for()
    saved = await page.evaluate("window.__test.calls.filter(c=>c.cmd==='save_host_schedule').at(-1).args.input")
    assert saved['watch_path'] == saved['workspace_path'] and saved['watch_from_now'] and not saved['days'], saved
    # A failure that will be tried again is news about the job, not a result.
    await page.evaluate("""() => {
      const now = Math.floor(Date.now()/1000);
      Object.assign(window.__jobs[0], {retry_at: now+300, last_run_at: now, runs:[{id:'r1',status:'error',error:'No AI model',attempts:1,started_at:now,finished_at:now}]});
    }""")
    await view.get_by_text('Did not work. Trying again', exact=False).wait_for()
    assert await view.locator('.keelbot-result').count() == 0
    await page.screenshot(path=str(OUTPUT / 'keelbot-retry.png'))
    await page.evaluate("""() => {
      const now = Math.floor(Date.now()/1000);
      Object.assign(window.__jobs[0], {retry_at: null, runs:[{id:'r1',status:'done',summary:'Two new files.',attempts:2,late:'asleep',due_at:now-3600,unanswered:'Search the web for: `Turku`',started_at:now,finished_at:now}]});
    }""")
    await view.get_by_text('The computer was asleep then.', exact=False).wait_for()
    await view.get_by_text('Worked on try 2.', exact=True).wait_for()
    await view.get_by_text('Nobody answered in time', exact=False).wait_for()
    await page.screenshot(path=str(OUTPUT / 'keelbot-notes.png'))
    assert not page.errors, page.errors
    await page.close()

async def keyboard_and_small_window(browser, port):
    """Chats and models open without a mouse, the list of chats has room in the
    smallest window, and a custom tool is not removed by one click."""
    page = await new_page(browser, port)
    await page.evaluate("window.__test.mcpServers=[{name:'files',command:'npx',args:[],env:{},enabled:false,scope:'global'}]")
    for text in ('Plan my weekend', 'Find a bike'):
        await page.locator('.sidebar-new-thread').click()
        await page.locator('#prompt-input').fill(text)
        await page.locator('#send-btn').click()
        await page.locator('.recent-item.active').get_by_text(text, exact=True).wait_for()
        await page.locator('#send-btn').wait_for()
    await page.set_viewport_size({'width': 880, 'height': 600})
    chats = page.locator('.recent-open')
    first = await chats.nth(0).bounding_box()
    second = await chats.nth(1).bounding_box()
    room = await page.locator('.sidebar-scroll').evaluate('(el) => el.clientHeight')
    assert room >= 100, room
    assert first and second
    await page.screenshot(path=str(OUTPUT / 'sidebar-smallest-window.png'))
    other = page.locator('.recent-item:not(.active) .recent-open').first
    title = await other.locator('.recent-title').inner_text()
    await page.locator('#thread-search').focus()
    for _ in range(40):
        await page.keyboard.press('Tab')
        if await other.evaluate('(el) => el === document.activeElement'):
            break
    await page.keyboard.press('Enter')
    await page.locator('.recent-item.active').get_by_text(title, exact=True).wait_for()

    await page.set_viewport_size({'width': 1440, 'height': 1000})
    await page.evaluate("window.__test.includeQueueModels = true")
    await page.locator('[data-view=models]').click()
    name = page.locator('[data-select-model="q-beta"] .model-name-btn')
    await name.focus()
    await page.keyboard.press('Enter')
    await page.locator('.models-inspector-col').get_by_role('heading', name='Beta 4B').wait_for()
    assert await name.evaluate('(el) => el === document.activeElement')

    await page.locator('[data-view=connectors]').click()
    remove = page.locator('[data-rm-mcp="files"]')
    await remove.click()
    await page.get_by_text('Remove “files”?').wait_for()
    await page.locator('#confirm-cancel-btn').click()
    assert not await page.evaluate("window.__test.calls.some(c=>c.cmd==='remove_mcp_server')")
    await remove.click()
    await page.locator('#confirm-ok-btn').click()
    await remove.wait_for(state='detached')
    assert not page.errors, page.errors
    await page.close()


async def text_size_reaches_every_text(browser, port):
    """Settings → Text size used to change about one text in eight."""
    page = await new_page(browser, port)
    sizes = """() => [...document.querySelectorAll('body *')]
      .filter(e => e.checkVisibility() && !e.closest('svg, option') && [...e.childNodes].some(n => n.nodeType === 3 && n.textContent.trim()))
      .map(e => ({text: e.textContent.trim().slice(0, 40), px: parseFloat(getComputedStyle(e).fontSize)}))"""
    async def pick(size):
        await page.locator('#open-customize-btn').click()
        button = page.locator(f'[data-size-pick="{size}"]')
        if not await button.is_visible():
            await page.locator('.settings-tab').get_by_text('Appearance').click()
        await button.click()
        await page.keyboard.press('Escape')
        await page.locator('#modal-backdrop').wait_for(state='hidden')
    for view in ('home', 'models', 'library', 'connectors'):
        await pick('regular')
        await page.locator(f'[data-view={view}]').click()
        regular = await page.evaluate(sizes)
        await pick('large')
        await page.locator(f'[data-view={view}]').click()
        large = await page.evaluate(sizes)
        assert len(regular) == len(large) > 10, (view, len(regular), len(large))
        same = [a['text'] for a, b in zip(regular, large) if b['px'] <= a['px']]
        assert not same, (view, same)
        assert min(a['px'] for a in regular) >= 11, view
    await page.set_viewport_size({'width': 880, 'height': 600})
    assert await page.evaluate('document.documentElement.scrollWidth <= innerWidth')
    room = await page.locator('.sidebar-scroll').evaluate('(el) => el.clientHeight')
    assert room >= 90, room
    await page.screenshot(path=str(OUTPUT / 'large-text-smallest-window.png'))
    assert not page.errors, page.errors
    await page.close()


async def github_account(browser, port):
    page = await new_page(browser, port)
    await page.locator('[data-view=keelbot]').click()
    view = page.locator('#view-keelbot')
    await view.get_by_text('GitHub check', exact=True).click()
    await view.get_by_role('button', name='Add job').click()
    await view.get_by_text('Connect GitHub first.', exact=True).wait_for()
    await page.screenshot(path=str(OUTPUT / 'keelbot-github-form.png'))
    await view.get_by_role('button', name='Connect GitHub').click()
    card = page.locator('#github-card')
    await card.get_by_role('button', name='Open GitHub’s key page').click()
    link = await page.evaluate("window.__test.calls.find(c=>c.cmd==='open_external_link').args.url")
    assert 'issues=read' in link and 'write' not in link, link
    await card.locator('#github-key').fill('ghp_old')
    await card.get_by_role('button', name='Connect', exact=True).click()
    await card.get_by_text('Use a fine-grained key.', exact=False).wait_for()
    await page.screenshot(path=str(OUTPUT / 'github-connect.png'))
    await card.locator('#github-key').fill('github_pat_test')
    await card.get_by_role('button', name='Connect', exact=True).click()
    await card.get_by_text('test-user · reading only', exact=True).wait_for()
    # The half-filled job is still there, and can be added now.
    await page.locator('[data-view=keelbot]').click()
    await view.get_by_role('button', name='Connect GitHub').wait_for(state='detached')
    await view.get_by_role('button', name='Add job').click()
    await view.get_by_text('Weekdays at 08:05 · Reads GitHub', exact=False).wait_for()
    saved = await page.evaluate("window.__test.calls.find(c=>c.cmd==='save_host_schedule').args.input")
    assert saved['accounts'] == ['github'] and not saved['allow_web'] and saved['app_preset'] == 'chat', saved
    await page.locator('[data-view=connectors]').click()
    mail = page.locator('#gmail-card')
    await mail.get_by_role('button', name='Sign in', exact=True).click()
    await mail.get_by_text('Choose the file from Google first.', exact=True).wait_for()
    await page.screenshot(path=str(OUTPUT / 'gmail-connect.png'), full_page=True)
    choose = lambda text: mail.locator('#gmail-file').set_input_files({'name': 'client.json', 'mimeType': 'application/json', 'buffer': text})
    await choose(b'{}')
    await mail.get_by_role('button', name='Sign in', exact=True).click()
    await mail.get_by_text('That is not the file from Google.', exact=False).wait_for()
    await choose(b'{"installed":{}}')
    await mail.get_by_role('button', name='Sign in', exact=True).click()
    await mail.get_by_text('me@example.com · reading only', exact=True).wait_for()
    await card.get_by_role('button', name='Disconnect').click()
    assert not await page.evaluate("window.__test.calls.some(c=>c.cmd==='disconnect_account')"), 'disconnected without asking'
    await page.locator('#confirm-ok-btn').click()
    await card.locator('#github-key').wait_for()
    assert not page.errors, page.errors
    await page.close()

async def search_service(browser, port):
    page = await new_page(browser, port)
    await page.locator('[data-view=connectors]').click()
    card = page.locator('#search-card')
    await card.get_by_text('On · free', exact=True).wait_for()
    await card.get_by_text('No account or key is needed.', exact=False).wait_for()
    assert not await card.locator('#search-key').is_visible(), 'the optional key must not look required'
    await page.screenshot(path=str(OUTPUT / 'search-free.png'))
    await card.get_by_text('Use your own search key', exact=False).click()
    for service, name in (('brave', 'Brave'), ('exa', 'Exa'), ('tavily', 'Tavily')):
        if not await card.locator('details').evaluate('node => node.open'):
            await card.locator('details > summary').click()
        await card.locator('select').select_option(service)
        await card.get_by_role('button', name=f'Open {name}’s key page').click()
        link = await page.evaluate("window.__test.calls.filter(c=>c.cmd==='open_external_link').at(-1).args.url")
        assert service in link, link
        if service == 'brave':
            await card.locator('#search-key').fill('wrong')
            await card.get_by_role('button', name='Use this key').click()
            await card.get_by_text('did not accept the request or the key.', exact=False).wait_for()
            await page.screenshot(path=str(OUTPUT / 'search-key.png'))
        await card.locator('#search-key').fill('secret-test')
        await card.get_by_role('button', name='Use this key').click()
        await card.get_by_text(f'{name} · your key', exact=True).wait_for()
        assert 'secret-test' not in await page.content(), 'the key is still on the page'
        removed = await page.evaluate("window.__test.calls.filter(c=>c.cmd==='remove_search_key').length")
        await card.get_by_role('button', name='Remove key').click()
        assert removed == await page.evaluate("window.__test.calls.filter(c=>c.cmd==='remove_search_key').length"), 'removed without asking'
        await page.locator('#confirm-ok-btn').click()
        await card.get_by_text('On · free', exact=True).wait_for()
    await page.evaluate("window.__search='damaged'")
    await page.locator('[data-view=home]').click()
    await page.locator('[data-view=connectors]').click()
    await card.get_by_text('web search is off.', exact=False).wait_for()
    await card.get_by_role('button', name='Remove key').click()
    await page.locator('#confirm-ok-btn').click()
    await card.get_by_text('On · free', exact=True).wait_for()
    assert not page.errors, page.errors
    await page.close()

async def job_chats_stay_closed(browser, port):
    """Work opens your own newest chat, never the one a Keelbot job just wrote."""
    page = await new_page(browser, port)
    await page.locator('[data-view=work]').click()
    await page.evaluate("""() => window.__test.sessions.unshift({id:'job', title:'Scheduled: Folder check', scheduled:true,
      app_preset:'general', workspace_path:'/test/reports', project_id:null, pinned:false, message_count:1, staged_edits:[],
      messages:[{id:'j1', role:'assistant', content:'What the job read', status:'done'}], updated_at:Date.now()/1000})""")
    await page.locator('[data-view=home]').click()
    await page.locator('[data-view=chat]').click()
    await page.locator('[data-view=work]').click()
    await page.wait_for_function("document.querySelector('#sessions-list .recent-item')")
    await page.wait_for_timeout(300)
    assert await page.get_by_text('What the job read', exact=True).count() == 0, 'Work opened the job chat'
    # A click in the list still opens it.
    await page.locator('#sessions-list').get_by_text('Scheduled: Folder check').click()
    await page.get_by_text('What the job read', exact=True).wait_for()
    assert not page.errors, page.errors
    await page.close()

async def home_activity(browser, port):
    page = await new_page(browser, port)
    await page.locator('#prompt-input').fill('Review my weekend idea')
    await page.evaluate("window.__test.holdDesktopTurn = true")
    await page.locator('#send-btn').click()
    await page.locator('#appr-deny').wait_for()
    await page.locator('[data-view=home]').click()
    await page.get_by_text('Waiting for your approval', exact=True).wait_for()
    await page.get_by_role('button', name='Review request').click()
    await page.locator('#appr-deny').wait_for()
    await page.locator('[data-view=home]').click()
    await page.screenshot(path=str(OUTPUT / 'home-approval.png'))
    await page.get_by_role('button', name='Stop', exact=True).click()
    await page.locator('#view-home').get_by_text('Chat · Stopped · just now', exact=True).wait_for()
    assert await page.evaluate("window.__test.calls.filter(c=>c.cmd==='stop_generation').length===1")
    await page.get_by_role('button', name='Open to retry', exact=True).click()
    await page.get_by_text('Part of your answer.', exact=True).wait_for()
    assert not page.errors, page.errors
    await page.close()

async def screens_during_a_reply(browser, port):
    """Looking around is fine during a reply; what must wait says so; and nothing
    stops running work without asking."""
    page = await new_page(browser, port)
    await page.evaluate("window.__test.holdDesktopTurn=true")
    await page.locator('#prompt-input').fill('What is the weather?')
    await page.locator('#send-btn').click()
    await page.locator('#stop-btn').wait_for()
    notice = page.locator('#global-notice')
    for view in ('models', 'library', 'connectors'):
        await page.locator(f'.mode-nav-item[data-view="{view}"]').click()
        await page.locator(f'#view-{view}').wait_for(state='visible')
        await page.keyboard.press('Escape')
    assert await notice.is_hidden()
    await page.locator('.mode-nav-item[data-view="tools"]').click()
    await notice.get_by_text('Keel is still answering').wait_for()

    # Back to the reply, which Escape on another screen did not stop.
    await page.locator('.mode-nav-item[data-view="chat"]').click()
    await page.locator('#stop-btn').wait_for()

    async def turn_off(answer):
        await page.locator('#model-pill-btn').click()
        await page.locator('#switcher-stop').click()
        await page.get_by_text('This stops if you continue.').wait_for()
        text = await page.locator('#modal-body').inner_text()
        await page.locator(answer).click()
        return text

    text = await turn_off('#confirm-cancel-btn')
    assert 'the reply in your chat' in text, text
    await page.evaluate("window.__test.finishDesktopTurn()")
    await page.locator('#send-btn').wait_for()
    await page.evaluate("window.__test.runningWork=['Morning mail']")
    text = await turn_off('#confirm-cancel-btn')
    assert '“Morning mail”' in text and 'reply' not in text, text
    assert await page.evaluate("window.__TAURI__.core.invoke('get_runtime_status').then(r=>r.state)") == 'running'
    await turn_off('#confirm-ok-btn')
    await page.wait_for_function("window.__TAURI__.core.invoke('get_runtime_status').then(r=>r.state==='stopped')")
    assert not page.errors, page.errors
    await page.close()


async def typed_text_stays(browser, port):
    """Text somebody typed is only thrown away when they say so."""
    page = await new_page(browser, port)

    # A form on Models, while a download redraws the screen.
    await page.locator('[data-view=models]').click()
    await page.locator('#models-external summary').click()
    await page.locator('#ws-ext-url').fill('https://models.example/v1')
    await page.locator('#ws-ext-key').fill('not-a-real-key')
    await page.locator('#ws-ext-name').fill('my-model')
    await page.evaluate("window.__test.emit('keel://download-queue-changed', {active_model_id:null, paused:false, items:[]})")
    assert await page.locator('#ws-ext-url').input_value() == 'https://models.example/v1'
    assert await page.locator('#ws-ext-key').input_value() == 'not-a-real-key'
    assert await page.locator('#ws-ext-remote').is_checked()
    assert await page.evaluate("document.activeElement.id") == 'ws-ext-name'
    await page.locator('#ws-ext-use').click()
    await page.get_by_text('Connected.', exact=True).wait_for()
    assert await page.locator('#ws-ext-key').input_value() == ''

    # A dialog, left by each of the ways that do not save.
    async def ask_on_leaving(field):
        for leave in (
            lambda: page.keyboard.press('Escape'),
            lambda: page.locator('#modal-close-btn').click(),
            lambda: page.locator('#modal-backdrop').click(position={'x': 5, 'y': 5}),
        ):
            await leave()
            await page.locator('#modal-unsaved').wait_for()
            await page.locator('#modal-keep-writing').click()
            await page.locator('#modal-unsaved').wait_for(state='hidden')
        assert await page.locator(field).input_value() == 'Something I wrote'
        await page.locator('#modal-close-btn').click()
        await page.screenshot(path=str(OUTPUT / f'unsaved-{field[1:]}.png'))
        await page.locator('#modal-discard').click()
        await page.locator('#modal-backdrop').wait_for(state='hidden')

    await page.locator('[data-view=chat]').click()
    await page.locator('#memory-btn').click()
    await page.keyboard.press('Escape')
    await page.locator('#modal-backdrop').wait_for(state='hidden')
    await page.locator('#memory-btn').click()
    await page.locator('#personal-context').fill('Something I wrote')
    await ask_on_leaving('#personal-context')
    await page.locator('#new-project-btn').click()
    await page.locator('#project-instructions').fill('Something I wrote')
    await ask_on_leaving('#project-instructions')

    # Continue sends its own words and leaves the message box alone.
    await page.evaluate("window.__test.holdDesktopTurn = true")
    await page.locator('#prompt-input').fill('Plan my weekend')
    await page.locator('#send-btn').click()
    await page.locator('#stop-btn').click()
    await page.locator('[data-continue-message]').wait_for()
    await page.locator('#prompt-input').fill('My next question')
    await page.locator('[data-continue-message]').click()
    await page.wait_for_function("window.__test.calls.filter(c=>c.cmd==='send_message').length===2")
    sent = await page.evaluate("window.__test.calls.findLast(c=>c.cmd==='send_message').args.input.prompt")
    assert sent.startswith('Continue where you left off.'), sent
    assert await page.locator('#prompt-input').input_value() == 'My next question'
    assert not page.errors, page.errors
    await page.close()


async def cancel_a_discover_download(browser, port):
    page = await new_page(browser, port)
    await page.locator('[data-view=models]').click()
    await page.locator('[data-mfilter="discover"]').click()
    buttons = page.locator('[data-discover-dl]')
    await buttons.nth(1).click()
    assert await buttons.all_inner_texts() == ['Download', 'Downloading…']
    await page.evaluate("""() => window.__test.emit('keel://download-progress',
        {model_id:'local:Ternary-Bonsai-2.5-27B-Q2_0.gguf', downloaded_bytes:2e9, total_bytes:8e9, done:false})""")
    await page.locator('#link-download').get_by_text('(25%)').wait_for()
    # Still there, with its progress, on another tab of Models.
    await page.locator('[data-mfilter="all"]').click()
    await page.locator('#link-download').get_by_text('(25%)').wait_for()
    await page.screenshot(path=str(OUTPUT / 'discover-download.png'))
    await page.locator('#link-download-cancel').click()
    await page.get_by_text('Download cancelled.', exact=True).wait_for()
    assert await page.locator('#link-download').count() == 0
    await page.locator('[data-mfilter="discover"]').click()
    assert await buttons.nth(1).is_enabled()
    assert not page.errors, page.errors
    await page.close()


async def one_button_voice(browser, port):
    page = await new_page(browser, port)
    # The microphone leads to the one button, not to a list of programs.
    await page.locator('#mic-btn').click()
    card = page.locator('#voice-card')
    install = card.get_by_role('button', name='Set up Voice (', exact=False)
    await install.wait_for()
    assert 'not sent anywhere' in await card.inner_text()
    assert await page.locator('#audio-packs-list').is_hidden()
    await page.screenshot(path=str(OUTPUT / 'voice-setup.png'))
    await install.click()
    await page.evaluate("window.__test.emit('keel://download-progress', {model_id:'voice', downloaded_bytes:400000000, total_bytes:800000000, done:false})")
    await card.get_by_text('(50%)', exact=False).wait_for()
    await page.wait_for_function("(() => { const bar=document.getElementById('dl-bar-voice'); return Math.abs(bar.offsetWidth / bar.parentElement.offsetWidth - 0.5) < 0.02; })()")
    await page.screenshot(path=str(OUTPUT / 'voice-downloading.png'))
    # Closing Settings does not lose the download or its progress.
    await page.locator('#modal-close-btn').click()
    await page.locator('#mic-btn').click()
    await card.get_by_text('(50%)', exact=False).wait_for()
    await card.locator('#voice-cancel').click()
    await install.wait_for()
    await install.click()
    await card.get_by_text('Starting…').wait_for()
    await page.evaluate("window.__test.voiceDownload.fail('error sending request')")
    await page.get_by_text('Keel couldn’t reach the internet'.replace('’', "'"), exact=False).wait_for()
    await install.click()
    await card.get_by_text('Starting…').wait_for()
    await page.evaluate("window.__test.voiceDownload.done(true)")
    await card.get_by_text('Ready.', exact=False).wait_for()
    await page.screenshot(path=str(OUTPUT / 'voice-ready.png'))
    finnish = card.locator('[data-voice-sample=fi]')
    await finnish.click()
    await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='speak_reply'&&c.args.text.startsWith('Hei!'))")
    await finnish.get_by_text('Hear Finnish', exact=True).wait_for()
    # With Voice ready the microphone records instead of opening Settings.
    await page.locator('#modal-close-btn').click()
    assert not await page.locator('#mic-btn').evaluate("(el) => el.classList.contains('needs-setup')")
    await page.evaluate("document.querySelector('#open-customize-btn').click()")
    await page.locator('[data-settings-tab="voice"]').click()
    remove = card.locator('#voice-remove')
    await remove.click()
    assert not await page.evaluate("window.__test.calls.some(c=>c.cmd==='remove_voice')"), 'removed without asking'
    await remove.click()
    await install.wait_for()
    # A computer Keel has no voice programs for says so.
    await page.evaluate("window.__test.voice.available = false")
    await page.locator('#modal-close-btn').click()
    await page.locator('#mic-btn').click()
    await card.get_by_text('not ready for this kind of computer', exact=False).wait_for()
    assert not page.errors, page.errors
    await page.close()

async def acp_code_mode(browser, port):
    """Code mode on Keel Code (CLI) over ACP: Code settings from the engine
    pill (tool set), then a live turn with a thought, a tool call, a GUI
    approval card for session/request_permission, the resulting diff, and Stop
    (session/cancel) keeping the partial answer."""
    page = await browser.new_page(viewport={'width':1440,'height':1000})
    page.errors = []
    page.on('pageerror', lambda e: page.errors.append(str(e)))
    await page.add_init_script(mock_for())
    await page.add_init_script("if (window.__test) window.__test.acpCli = true;")
    page.set_default_timeout(10000)
    await page.goto(f'http://127.0.0.1:{port}')
    await page.locator('[data-view=code]').click()
    await page.locator('#harness-pill-label').get_by_text('Engine: Keel Code (CLI)', exact=True).wait_for()
    # The engine pill opens Code settings with the tool set in view.
    await page.locator('#harness-pill-btn').click()
    profile = page.locator('#cust-profile')
    await profile.wait_for()
    box, modal = await profile.bounding_box(), await page.locator('#modal-body').bounding_box()
    assert box and modal['y'] <= box['y'] and box['y'] + box['height'] <= modal['y'] + modal['height'], \
        ('Code tools must be on screen when opened from the engine pill', box, modal)
    assert await profile.evaluate('el => el === document.activeElement')
    assert await profile.input_value() == 'full'
    options = await profile.locator('option').evaluate_all('els => els.map(e => e.value)')
    assert options == ['minimal', 'standard', 'full'], options
    await profile.select_option('minimal')
    await page.screenshot(path=str(OUTPUT / 'code-settings-profile.png'))
    # There is no Save button: a choice saves by itself.
    await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='save_customize_settings' && c.args.update.code_profile==='minimal' && c.args.update.harness_mode==='keel-cli')")
    await page.locator('#modal-close-btn').click()
    await page.locator('#modal-backdrop').wait_for(state='hidden')
    await page.locator('#harness-pill-btn').click()
    assert await page.locator('#cust-profile').input_value() == 'minimal', 'saved tool set is shown next time'
    await page.locator('#modal-close-btn').click()

    await page.locator('#prompt-input').fill('Fix add() in calc.py')
    await page.locator('#send-btn').click()
    card = page.locator('.approval-card')
    await card.get_by_text('Change calc.py', exact=False).wait_for()
    # The card shows what the edit changes, not only the file name.
    preview = await card.locator('.approval-preview').inner_text()
    assert '-    return a - b' in preview and '+    return a + b' in preview, preview
    await page.get_by_text('Read calc.py before editing.', exact=False).wait_for(state='attached')
    await page.screenshot(path=str(OUTPUT / 'code-acp-approval.png'))
    await page.locator('#appr-once').click()
    await page.wait_for_function("window.__test.acpDecision === 'allow_once'")
    await page.locator('.approval-card').wait_for(state='detached')
    assert await page.locator('#telemetry-left').inner_text() != 'Waiting for approval'
    await page.locator('.subagent-pill').get_by_text('researcher: verify calc.py', exact=False).wait_for()
    assert '1 worker' in await page.locator('#telemetry-left').inner_text()
    line = page.locator('.inline-edit-card.compact')
    await line.get_by_text('Keel CLI edit · calc.py', exact=False).wait_for()
    assert await line.locator('.diff-line').count() == 0, 'the diff is in the panel, not twice'
    start = page.locator('#code-worktree-create')
    await start.wait_for()
    assert 'btn-primary' not in await start.get_attribute('class')
    await page.locator('#viewer-content').get_by_text('already changed files in your folder', exact=False).wait_for()
    await page.screenshot(path=str(OUTPUT / 'code-edit-line.png'))
    await page.get_by_text('Fixed add(). Now running', exact=False).first.wait_for()
    await page.locator('[data-viewer-tab=diff]').wait_for()
    await page.get_by_text('return a + b', exact=False).first.wait_for(state='attached')
    await page.evaluate("""window.__test.emit('keel://agent-event', {type:'thinking_delta',text:'Verify result. '.repeat(400)})""")
    thought = page.locator('[data-details-id="live-thought"]')
    await thought.locator('summary').click()
    await page.wait_for_function("""() => {
        const pre = document.querySelector('[data-details-id="live-thought"] pre');
        return pre && pre.textContent.includes('editing.\\n\\nVerify') && pre.clientHeight > 0 && pre.scrollHeight > pre.clientHeight;
    }""")
    await page.screenshot(path=str(OUTPUT / 'code-acp-streaming.png'))
    # Stop is a real session/cancel: the turn ends and the partial answer stays.
    await page.locator('#stop-btn').click()
    await page.wait_for_function("window.__test.acpCancelled === true")
    assert await page.evaluate("window.__test.calls.filter(c=>c.cmd==='stop_generation').length===1")
    await page.get_by_text('Fixed add(). Now running', exact=False).first.wait_for()
    await page.locator('#send-btn').wait_for()
    assert await page.locator('.subagent-pill').count() == 0
    # The CLI already wrote this edit: no second Approve, but it can be undone.
    assert await page.locator('#diff-pane-approve').count() == 0
    await page.locator('#diff-pane-undo').click()
    await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='undo_staged_edit_cmd' && c.args.editId==='acp-edit-1')")
    await page.get_by_text('Undone · change reverted.', exact=False).first.wait_for()
    await page.screenshot(path=str(OUTPUT / 'code-acp-undo.png'))
    assert not page.errors, page.errors
    await page.close()

async def main(port):
    async with async_playwright() as p:
        browser = await p.chromium.launch(executable_path=os.environ.get('CHROMIUM_BIN') or shutil.which('chromium'), args=['--no-sandbox'])
        page = await browser.new_page(viewport={'width':1440,'height':1000})
        errors=[]
        page.on('pageerror', lambda e:errors.append(str(e)))
        await page.add_init_script(mock_for())
        page.set_default_timeout(10000)
        await page.goto(f'http://127.0.0.1:{port}')
        await page.get_by_role('heading', name='What can I help with?', exact=True).wait_for()
        assert await page.locator('#workspace-pill-btn').is_hidden()
        # Opening the app leaves the installed model off so it does not take the GPU.
        await page.locator('#model-pill-label').get_by_text('Start your AI', exact=False).wait_for()
        await page.locator('#telemetry-left').get_by_text('Your AI is off. Send a message to start it.', exact=True).wait_for()
        assert not await page.evaluate("window.__test.calls.some(c=>c.cmd==='auto_start_model')")
        # Quick model switcher opens right in place from the top pill.
        await page.locator('#model-pill-btn').click()
        await page.locator('#model-switcher-menu').get_by_text('ON THIS COMPUTER', exact=False).wait_for()
        await page.keyboard.press('Escape')
        await page.locator('#model-switcher-menu').wait_for(state='hidden')
        # Settings hides developer options (llama-server / Code engine) by default and supports Paper light theme.
        await page.locator('#open-customize-btn').click()
        assert await page.locator('#cust-llama').is_hidden()
        await page.locator('[data-settings-tab="appearance"]').click()
        await page.locator('[data-tone-pick="paper"]').click()
        assert await page.evaluate("document.documentElement.dataset.tone === 'paper'")
        await page.locator('[data-tone-pick="ink"]').click()
        assert await page.evaluate("document.documentElement.dataset.tone === 'ink'")
        # Text typed just before closing is still saved.
        await page.locator('[data-settings-tab="ai"]').click()
        await page.locator('.settings-panel').get_by_text('Advanced', exact=True).first.click()
        await page.locator('#cust-llama').fill('/opt/my-engine')
        await page.locator('#modal-close-btn').click()
        await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='save_customize_settings' && c.args.update.llama_server_path==='/opt/my-engine')")
        await page.locator('#open-customize-btn').click()
        # Downloaded weights need a runner. Registering one enables the native contract.
        await page.locator('[data-settings-tab="voice"]').click()
        await page.get_by_text('Use your own voice programs', exact=True).click()
        whisper = page.locator('[data-audio-pack="stt-whisper-tiny-q5"]')
        await whisper.locator('[data-audio-download]').click()
        await whisper.locator('[data-audio-remove]').wait_for()
        await page.get_by_text('Test voice, and saved recordings', exact=True).click()
        await page.locator('#audio-try-stt').click()
        await page.locator('#audio-try-status').get_by_text('No local runner is registered', exact=False).wait_for()
        prompts = iter(("whisper-cli", ""))
        async def answer_whisper_prompt(dialog):
            await dialog.accept(next(prompts))
        page.on('dialog', answer_whisper_prompt)
        await whisper.locator('[data-audio-whisper]').click()
        await whisper.get_by_text('Ready ·', exact=False).wait_for()
        page.remove_listener('dialog', answer_whisper_prompt)
        tts = page.locator('[data-audio-pack="tts-local-en"]')
        page.once('dialog', lambda dialog: dialog.accept('fixture-tts'))
        await tts.locator('[data-audio-runner]').click()
        await tts.get_by_text('Ready ·', exact=False).wait_for()
        await page.locator('#audio-try-stt').click()
        await page.locator('#audio-try-status').get_by_text('STT ok:', exact=False).wait_for()
        await page.locator('#audio-try-tts').click()
        await page.locator('#audio-try-status').get_by_text('TTS ok', exact=False).wait_for()
        await page.screenshot(path=str(OUTPUT / 'audio-runners.png'))
        await page.locator('#audio-artifacts-list').get_by_text('smoke-stt.txt', exact=False).wait_for()
        await page.locator('#audio-artifacts-clear').click()
        assert not await page.evaluate("window.__test.calls.some(c=>c.cmd==='clear_audio_artifacts')"), 'deleted without asking'
        await page.locator('#audio-artifacts-clear').get_by_text('Click again to delete all').click()
        await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='clear_audio_artifacts')")
        # Every phone has its own key: a new one appears by itself, can be trusted and removed.
        await page.locator('[data-settings-tab="devices"]').click()
        await page.locator('[data-phone="old"]').get_by_text('share one old code', exact=False).wait_for()
        assert await page.locator('[data-phone-commands]').count() == 0, 'old shared code offered commands'
        await page.evaluate("window.__test.phones.push({id:'new',name:'Phone 1',added_at:Date.now()/1000,last_seen:Date.now()/1000,may_run_commands:false,shared:false})")
        await page.locator('[data-phone="new"]').wait_for()
        await page.locator('svg[data-code="2"]').wait_for()
        assert not await page.locator('[data-phone-commands="new"]').is_checked()
        await page.locator('[data-phone-name="new"]').fill('My iPhone')
        await page.locator('[data-phone-name="new"]').press('Tab')
        await page.wait_for_function("window.__test.phones[1].name==='My iPhone'")
        await page.locator('[data-phone-commands="new"]').click()
        await page.wait_for_function("window.__test.phones[1].may_run_commands===true")
        await page.screenshot(path=str(OUTPUT / 'phones.png'))
        await page.locator('[data-phone-remove="old"]').click()
        assert await page.evaluate("window.__test.phones.length") == 2, 'removed without asking'
        await page.locator('[data-phone-remove="old"]').get_by_text('Click again to remove').click()
        await page.locator('[data-phone="old"]').wait_for(state='detached')
        # App updates check in Settings surfaces the 1-click Update & restart banner.
        await page.locator('[data-settings-tab="general"]').click()
        await page.evaluate("window.__test.fakeUpdate = true")
        await page.locator('#check-app-update-btn').click()
        await page.locator('#install-app-update-btn').get_by_text('Update & restart', exact=True).wait_for()
        await page.locator('#modal-close-btn').click()
        await page.locator('#update-banner').get_by_text('Keel v0.8.0 available', exact=True).wait_for()
        # The system's password box is explained before it opens; cancelling it brings the button back.
        await page.locator('#update-banner-action').click()
        await page.evaluate("window.__test.emit('keel://app-update-progress', {downloaded_bytes: 9, total_bytes: 9, done: true, needs_password: true})")
        await page.locator('#update-banner').get_by_text('Your computer asks for your password', exact=False).wait_for()
        await page.screenshot(path=str(OUTPUT / 'update-password.png'))
        await page.evaluate("window.__test.cancelPassword()")
        await page.locator('#update-banner-action').get_by_text('Update & restart', exact=True).wait_for()
        await page.locator('#update-banner-dismiss').click()
        await page.locator('#update-banner').wait_for(state='hidden')
        await page.locator('#prompt-input').fill('Hello Keel')
        await page.locator('#send-btn').click()
        await page.get_by_text('Ready to help.',exact=True).wait_for()
        await page.locator('#context-meter-pill').wait_for(state='visible')
        assert await page.locator('#viewer-pane').is_hidden()
        await page.screenshot(path=str(OUTPUT / 'chat.png'))
        # Attach a source, inspect it, then save explicit cross-conversation preferences.
        await page.evaluate('window.__test.pickWithError = true')
        await page.locator('#attach-docs-btn').click()
        await page.locator('[data-pending-source]').first.wait_for()
        await page.get_by_text('broken.docx: Could not read Word document.', exact=True).wait_for()
        await page.locator('#prompt-input').fill('Summarize the attached brief')
        await page.locator('#send-btn').click()
        await page.locator('[data-message-source]').first.wait_for()
        await page.locator('[data-message-source]').first.click()
        await page.locator('.document-text').get_by_text('Project Harbor budget is 4800 euros.',exact=True).wait_for()
        await page.locator('#modal-close-btn').click()
        await page.locator('[data-message-source]').nth(1).click()
        await page.locator('.modal img.generated-image').wait_for()
        await page.locator('.document-text').get_by_text('Total due: 480 EUR',exact=True).wait_for()
        await page.locator('#modal-close-btn').click()
        await page.locator('#memory-btn').click()
        await page.locator('#personal-context').fill('I am vegetarian and prefer concise answers.')
        await page.locator('#memory-save').click()
        await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='save_personal_context'&&c.args.text.includes('vegetarian'))")
        # Settings opens the same Memory, not a second one.
        await page.locator('#open-customize-btn').click()
        await page.locator('[data-settings-tab="ai"]').click()
        await page.locator('#cust-memory').click()
        assert await page.locator('#personal-context').input_value() == 'I am vegetarian and prefer concise answers.'
        await page.locator('#modal-close-btn').click()
        # Project instructions and documents have a persistent, editable home.
        await page.locator('#new-project-btn').click()
        await page.locator('#project-name').fill('Harbor')
        await page.locator('#project-instructions').fill('Write for local cafes.')
        await page.evaluate('window.__test.pickWithError = true')
        await page.locator('#project-add-docs').click()
        await page.locator('.source-list').get_by_text('brief.txt', exact=True).wait_for()
        await page.get_by_text('broken.docx: Could not read Word document.', exact=True).wait_for()
        await page.locator('#project-save').click()
        await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='save_project'&&c.args.project.documents.length===2)")
        await page.locator('[data-project]').filter(has_text='Harbor').wait_for()
        await page.get_by_role('heading', name='Chat', exact=True).wait_for()
        # Renaming/pinning keeps a thread manageable as history grows.
        await page.locator('#thread-settings-btn').click()
        await page.locator('#thread-title').fill('Harbor planning')
        await page.locator('#thread-pinned').check()
        await page.locator('#thread-save').click()
        await page.locator('#thread-search').fill('Harbor')
        await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='search_threads'&&c.args.query==='Harbor')")
        await page.locator('#thread-search').fill('')
        # A past conversation can be attached as context in a new chat.
        await page.locator('#new-agent-btn').click()
        await page.locator('#attach-conversation-btn').click()
        # "Harbor planning" is empty, so it is not offered, even across projects.
        await page.locator('#context-search').fill('Harbor')
        await page.locator('#context-all-projects').check()
        await page.get_by_text('No matching conversations.', exact=True).wait_for()
        await page.locator('#context-search').fill('attached brief')
        await page.locator('[data-context-thread]').first.click()
        await page.locator('#context-preview pre').get_by_text('You: Summarize the attached brief', exact=False).wait_for()
        await page.screenshot(path=str(OUTPUT / 'conversation-context-preview.png'))
        await page.locator('#attach-context').click()
        await page.locator('[data-pending-source]').filter(has_text='Conversation ·').wait_for()
        await page.screenshot(path=str(OUTPUT / 'conversation-context-attached.png'))
        await page.locator('#prompt-input').fill('What did we decide about the budget?')
        await page.locator('#send-btn').click()
        await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='send_message'&&(c.args.input.attachments||[]).some(a=>a.kind==='conversation'&&a.text.includes('Summarize the attached brief')))")

        await page.locator('[data-view=work]').click()
        await page.get_by_role('heading',name='Work',exact=True).wait_for()
        await page.locator('#empty-open-folder').wait_for()
        await page.screenshot(path=str(OUTPUT / 'work-folder-first.png'))
        await page.evaluate("window.__test.cancelPicker = true")
        await page.locator('#prompt-input').fill('Make a project brief')
        await page.locator('#send-btn').click()
        await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='pick_workspace_folder')")
        assert await page.locator('#prompt-input').input_value() == 'Make a project brief'
        assert await page.evaluate("!window.__test.calls.some(c=>c.cmd==='send_message' && c.args.input.prompt==='Make a project brief')")
        await page.evaluate("window.__test.cancelPicker = false")
        await page.locator('#send-btn').click()
        await page.locator('[data-edit-approve]').wait_for()
        assert await page.evaluate("window.__test.calls.filter(c=>c.cmd==='send_message' && c.args.input.prompt==='Make a project brief' && c.args.input.workspace_path==='/test/project').length === 1")
        await page.screenshot(path=str(OUTPUT / 'work.png'))
        await page.locator('[data-edit-approve]').click()
        await page.locator('.inline-edit-card.compact .inline-edit-state.applied').wait_for()
        # The panel shows the file, so the thread keeps one line. Closing the panel brings the card back, folded.
        assert await page.locator('#chat-scroll [data-edit-undo]').count() == 0
        await page.locator('#close-viewer-btn').click()
        card = page.locator('details.inline-edit-card')
        await card.wait_for()
        assert not await card.evaluate('el => el.open'), 'a saved draft must not unfold its text'
        await page.get_by_text('Approved · written to workspace',exact=True).wait_for(state='attached')
        await page.locator('#toggle-viewer-btn').click()
        await page.locator('[data-edit-show]').click()
        await page.get_by_role('heading',name='Brief',exact=True).wait_for()
        await page.locator('[data-view=code]').click()
        await page.get_by_role('heading',name='Code',exact=True).wait_for()
        assert await page.locator('#harness-pill-btn').is_visible()
        assert await page.locator('#viewer-pane').is_visible()
        await page.locator('#prompt-input').fill('Inspect this repository')
        await page.evaluate("window.__test.emit('keel://preference-saved', {})")
        await page.locator('#global-notice').get_by_text('Saved to Memory.', exact=False).wait_for()
        toast_box = await page.locator('#global-notice').bounding_box()
        send_box = await page.locator('#send-btn').bounding_box()
        assert toast_box['y'] + toast_box['height'] < send_box['y']
        await page.screenshot(path=str(OUTPUT / 'code-send-with-toast.png'))
        await page.locator('#send-btn').click()
        await page.get_by_text('Ready to help.',exact=True).wait_for()
        assert await page.locator('#global-notice').is_visible()
        await page.locator('[data-viewer-tab=diff]').click()
        await page.locator('#code-worktree-create').click()
        await page.locator('#code-test-cmd').fill('pytest -q --fail')
        await page.locator('#code-test-run').click()
        await page.locator('.worktree-test-result.failed').get_by_text('exit 1', exact=False).wait_for()
        await page.locator('#code-test-cmd').fill('pytest -q')
        await page.locator('#code-test-run').click()
        await page.locator('.worktree-test-result.passed').get_by_text('exit 0', exact=False).wait_for()
        await page.locator('#code-patch-apply').click()
        await page.locator('#code-patch-undo').wait_for()
        await page.locator('#publish-pr-btn').click()
        await page.locator('#pub-commit').fill('Update brief')
        # On a short window the form scrolls; the description must stay readable.
        size = page.viewport_size
        await page.set_viewport_size({'width': 1000, 'height': 700})
        assert (await page.locator('#pub-body').bounding_box())['height'] > 80, 'description box is squashed'
        await page.set_viewport_size(size)
        await page.locator('#pub-submit').click()
        await page.locator('#pub-status [data-external-link="https://github.com/example/repo/pull/99"]').click()
        await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='open_external_link' && c.args.url==='https://github.com/example/repo/pull/99')")
        await page.locator('#modal-close-btn').click()
        await page.screenshot(path=str(OUTPUT / 'code.png'))
        await page.locator('#code-patch-undo').click()
        await page.locator('#code-patch-undo').wait_for(state='hidden')
        active_thread = page.locator('.recent-item.active')
        await active_thread.hover()
        await active_thread.get_by_role('button', name='Delete chat').click()
        await page.locator('#global-notice').get_by_role('button', name='Undo', exact=True).click()
        await page.locator('#global-notice').get_by_text('Conversation restored.').wait_for()
        await active_thread.get_by_text('Inspect this repository', exact=True).wait_for()
        await page.locator('[data-view=tools]').click()
        await page.locator('[data-open-preset="study"]').wait_for()
        apps_hub_text = await page.locator('#view-tools').inner_text()
        for jargon in ('GGUF', 'Safetensors', 'loopback', 'Ken Burns', 'FFmpeg'):
            assert jargon not in apps_hub_text, (jargon, apps_hub_text)
        assert await page.locator('#app-workspace').count() == 0
        await page.locator('#tool-images-open').click()
        # One button sets pictures up; cancelling keeps the offer.
        await page.get_by_role('button', name='Set up pictures (4.9 GB)').click()
        await page.evaluate("window.__test.emit('keel://download-progress',{model_id:'pictures',downloaded_bytes:2628046019,total_bytes:5256092039,done:false})")
        await page.locator('#dl-prog-pictures').get_by_text('50%', exact=False).wait_for()
        await page.screenshot(path=str(OUTPUT / 'pictures-downloading.png'))
        await page.locator('#pictures-cancel').click()
        await page.locator('#pictures-install').click()
        await page.locator('#pictures-cancel').wait_for()
        await page.evaluate("window.__test.picturesDownload(true)")
        await page.locator('#pictures-install').wait_for(state='detached')
        await page.locator('#image-keel-size').select_option('1344x768')
        assert await page.locator('#image-steps').count() == 0
        await page.locator('#image-prompt').fill('A red bicycle')
        await page.locator('#image-generate').click()
        await page.get_by_text('Finished', exact=True).wait_for()
        drawn = await page.evaluate("window.__test.calls.findLast(c=>c.cmd==='start_image_job').args.request")
        assert (drawn['backend'], drawn['width'], drawn['height']) == ('keel', 1344, 768), drawn
        # A step changes one line and leaves the text being written alone.
        await page.evaluate("window.__test.emit('keel://image-job', {id:document.querySelector('[data-job]').dataset.job,status:'running',progress:[2,4],request:{backend:'keel'}})")
        await page.screenshot(path=str(OUTPUT / 'pictures-ready.png'))
        # A picture program of one's own still works.
        await page.locator('.advanced-disclosure summary').first.click()
        await page.locator('#image-backend').select_option('server')
        await page.locator('.advanced-disclosure').first.evaluate('(el) => { el.open = true; }')
        await page.locator('#image-connect').click()
        await page.get_by_text('Image server connected. Choose a checkpoint and output folder.',exact=True).wait_for()
        await page.locator('#image-prompt').fill('A lakeside cabin')
        await page.evaluate('window.__test.includeSlidePhotos = true')
        await page.locator('#image-generate').click()
        await page.wait_for_function("[...document.querySelectorAll('.image-job .capability-badge')].filter(b=>b.textContent==='Finished').length===2")
        await page.wait_for_function("document.querySelector('.generated-image')?.naturalWidth > 0")
        await page.locator('#view-tools').evaluate('(el) => { el.scrollTop = 0; }')
        await page.screenshot(path=str(OUTPUT / 'tools.png'))
        await page.locator('#apps-back').click()
        await page.locator('#tool-video-open').click()
        await page.locator('#video-render').wait_for()
        # One button sets short videos up.
        await page.get_by_role('button', name='Set up short videos (27 MB)').click()
        await page.evaluate("window.__test.emit('keel://download-progress',{model_id:'videos',downloaded_bytes:14311543,total_bytes:28623086,done:false})")
        await page.locator('#dl-prog-videos').get_by_text('50%', exact=False).wait_for()
        await page.screenshot(path=str(OUTPUT / 'videos-downloading.png'))
        await page.evaluate("window.__test.videosDownload()")
        await page.locator('#videos-remove').wait_for()
        # Nothing is made up: no scenes until the user adds a photo and a line.
        assert await page.locator('.video-scene-card').count() == 0
        assert await page.locator('#video-render').is_disabled()
        await page.locator('[data-insert-media="lake.jpg"]').click()
        assert await page.locator('[data-scene-field="narration"]').input_value() == ''
        assert 'scene 1' in await page.locator('#video-missing').inner_text()
        await page.locator('[data-scene-field="narration"]').fill('The lake was still.')
        await page.locator('#video-render').click()
        await page.locator('[data-load-storyboard]').first.wait_for()
        await page.screenshot(path=str(OUTPUT / 'tools-video.png'))
        await page.locator('#apps-back').click()
        await page.locator('#tool-carousels-open').click()
        # The folder comes first, and slides without a photo cannot be built.
        folder, about = [await page.locator(at).bounding_box() for at in ('#slides-folder', '#slides-about')]
        assert folder['y'] < about['y']
        assert await page.locator('#slides-build').is_disabled()
        await page.locator('#slides-about').fill('Weekend trip to Porvoo')
        await page.locator('[data-add-slide-photo="lake.jpg"]').click()
        await page.locator('[data-add-slide-photo="screenshot.png"]').click()
        await page.locator('[data-slide-head="1"]').fill('Lake outside town')
        await page.locator('[data-slide-body="1"]').fill('')
        await page.locator('[data-slide-head="2"]').fill('Walking directions')
        await page.locator('[data-slide-body="2"]').fill('Follow the riverside path.')
        await page.locator('[data-move-photo="1"][data-dir="-1"]').click()
        assert await page.locator('[data-slide-head="1"]').input_value() == 'Walking directions'
        assert await page.locator('[data-slide-body="1"]').input_value() == 'Follow the riverside path.'
        assert await page.locator('[data-slide-body="2"]').input_value() == ''
        await page.locator('#slides-build').click()
        await page.locator('#slides-preview-frame').wait_for()
        slides = await page.evaluate("window.__test.calls.find(c => c.cmd === 'build_photo_slides').args.request.slides")
        assert [(s['photo_path'], s['headline'], s['style']) for s in slides[1:3]] == [
            ('screenshot.png', 'Walking directions', 'screenshot'), ('lake.jpg', 'Lake outside town', 'photo')
        ], slides
        # One picture for each slide, in the size that social media shows whole.
        await page.locator('#slides-save-pictures').click()
        await page.locator('#slides-show-pictures').wait_for()
        saved = await page.evaluate("""async () => {
            const {relPath, pictures} = window.__test.calls.find(c => c.cmd === 'save_slide_pictures').args;
            const sizes = [];
            for (const data of pictures) {
                const image = new Image(); image.src = 'data:image/png;base64,' + data; await image.decode();
                const canvas = document.createElement('canvas'); canvas.width = image.width; canvas.height = image.height;
                const context = canvas.getContext('2d'); context.drawImage(image, 0, 0);
                const pixels = context.getImageData(0, 0, image.width, image.height).data;
                let accent = 0;
                for (let i = 0; i < pixels.length; i += 4) accent += pixels[i] === 255 && pixels[i + 1] === 136 && pixels[i + 2] === 0;
                sizes.push([image.width, image.height, accent > 500]);
            }
            return {relPath, sizes};
        }""")
        assert saved == {'relPath': 'photo-slides/weekend-trip-to-porvoo.html', 'sizes': [[1080, 1350, True]] * 4}, saved
        await page.screenshot(path=str(OUTPUT / 'tools-photo-slides.png'))
        await page.locator('[data-remove-photo="0"]').click()
        assert await page.locator('[data-slide-head="1"]').input_value() == 'Lake outside town'
        assert await page.locator('[data-slide-body="1"]').input_value() == ''
        # Rewrite changes the deck on screen, in the same file.
        await page.locator('#slides-change-input').fill('Make it funnier')
        await page.locator('#slides-apply-change').click()
        await page.wait_for_function("window.__test.calls.filter(c => c.cmd === 'build_photo_slides').length === 2")
        builds = await page.evaluate("window.__test.calls.filter(c => c.cmd === 'build_photo_slides').map(c => c.args.request)")
        assert [(b['path'], b['replace']) for b in builds] == [
            ('photo-slides/weekend-trip-to-porvoo.html', False), ('photo-slides/weekend-trip-to-porvoo.html', True)
        ], builds
        assert builds[1]['slides'][0]['headline'] == 'Weekend in Porvoo', builds[1]
        await page.locator('#apps-back').click()
        await page.locator('#tool-decide-open').click()
        await page.locator('#check-toggle-paste').click()
        await page.locator('#check-paste-text').fill('Electricity Bill\nAmount due: 68 EUR\nDue by Friday.')
        await page.locator('#check-add-paste').click()
        await page.locator('#check-run').click()
        await page.locator('#document-check-host').get_by_text('94%', exact=False).first.wait_for()
        document_check = page.locator('#document-check-host')
        await document_check.get_by_text('Source · Part 2 of 3 · “Amount due: 68 EUR”', exact=True).wait_for()
        await document_check.get_by_text('Unsure', exact=True).wait_for()
        await document_check.get_by_text('58% · Review', exact=True).wait_for()
        assert await document_check.get_by_text('0%', exact=True).count() == 0
        await document_check.evaluate("(el) => el.scrollIntoView({block: 'start'})")
        await page.screenshot(path=str(OUTPUT / 'tools-check-documents.png'))
        # Another question set keeps the answers that are there, and says they are older.
        await page.locator('#check-new-prompt').fill('Is there a late fee?')
        await page.locator('#check-add-q').click()
        await page.locator('#check-outdated').wait_for()
        await page.locator('[data-pack="contracts"]').click()
        await document_check.get_by_text('Source · Part 2 of 3 · “Amount due: 68 EUR”', exact=True).wait_for()
        await page.locator('#check-save-csv').click()
        asked = await page.evaluate("window.__test.calls.findLast(c => c.cmd === 'export_document_check_csv').args.questions.map(q => q.id)")
        assert asked == ['q-pay', 'q-kind', 'q-when'], asked
        await page.locator('#check-run').click()
        await page.locator('#check-outdated').wait_for(state='detached')
        asked = await page.evaluate("window.__test.calls.findLast(c => c.cmd === 'run_document_check').args.questions.map(q => q.prompt)")
        assert len(asked) == 4 and asked[-1] == 'Is there a late fee?', asked
        await page.evaluate('window.__test.holdDocumentCheck = true')
        await page.locator('#check-run').click()
        await page.wait_for_function('Boolean(window.__test.documentCheck)')
        await page.locator('#check-stop').scroll_into_view_if_needed()
        await page.screenshot(path=str(OUTPUT / 'tools-stop-document-check.png'))
        await page.locator('#check-stop').click()
        await page.get_by_text('Document check stopped.', exact=True).wait_for()
        await page.locator('#check-copy-csv').wait_for()
        assert await page.locator('#check-run').is_enabled()
        await page.locator('[data-remove-doc="0"]').click()
        await page.locator('#check-outdated').wait_for()
        assert await page.locator('#check-run').is_disabled()
        await page.evaluate('window.__test.pickPartialDocument = true')
        await page.locator('#check-pick-files').click()
        await document_check.get_by_text('Partial import').wait_for()
        await document_check.get_by_text('damaged.pdf: Could not read PDF.').wait_for()
        await page.locator('#check-run').click()
        await document_check.get_by_text('Only part of this document was imported.').wait_for()
        sent = await page.evaluate("window.__test.calls.findLast(c => c.cmd === 'run_document_check').args.documents")
        assert sent[0]['truncated'] is True, sent
        await page.locator('#check-save-csv').click()
        saved = await page.evaluate("window.__test.calls.findLast(c => c.cmd === 'export_document_check_csv').args.results")
        assert saved[0]['truncated'] is True, saved
        await document_check.evaluate("(el) => el.scrollIntoView({block: 'start'})")
        await page.screenshot(path=str(OUTPUT / 'tools-check-partial-document.png'))
        await page.get_by_text('Saved spreadsheet to document-check-results.csv.', exact=True).wait_for(state='hidden')
        await page.evaluate("window.__test.emit('tauri://drag-drop', {paths:['/test/unreadable.pdf','/test/dropped-invoice.txt']})")
        await document_check.get_by_text('dropped-invoice.txt').wait_for()
        await document_check.get_by_text('unreadable.pdf: Could not read PDF.').wait_for()
        assert await page.locator('#attachment-chips').get_by_text('dropped-invoice.txt').count() == 0
        await page.locator('#check-outdated').wait_for()
        await document_check.evaluate("(el) => el.scrollIntoView({block: 'start'})")
        await page.screenshot(path=str(OUTPUT / 'tools-check-dropped-document.png'))
        await page.locator('#check-run').click()
        await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='run_document_check'&&c.args.documents.some(d=>d.name==='dropped-invoice.txt'))")
        await page.locator('#check-copy-csv').wait_for()
        await page.evaluate("window.__test.failDocumentCheck = true")
        await page.locator('#check-run').click()
        await document_check.get_by_text('Couldn’t finish checking 1 of 2 documents.', exact=True).wait_for()
        await document_check.get_by_text('increasing the context size in Models.', exact=False).wait_for()
        await document_check.get_by_text('Source · Part 2 of 3 · “Amount due: 68 EUR”', exact=True).first.wait_for()
        await document_check.evaluate("(el) => el.scrollIntoView({block: 'start'})")
        await page.screenshot(path=str(OUTPUT / 'tools-check-context-error.png'))
        await page.locator('#check-clear-docs').click()
        await page.evaluate('window.__test.pickPhotosForCheck = true')
        await page.locator('#check-pick-files').click()
        await document_check.get_by_text('· No text extracted', exact=True).wait_for()
        await page.locator('#check-run').click()
        await document_check.get_by_text('No text was extracted from this photo.', exact=False).wait_for()
        await document_check.get_by_text('Source · Part 2 of 3 · “Amount due: 68 EUR”', exact=True).first.wait_for()
        photos = await page.evaluate("window.__test.calls.findLast(c=>c.cmd==='run_document_check').args.documents")
        assert [(photo['name'], photo['image_only'], photo['text']) for photo in photos] == [
            ('blank.png', True, ''), ('readable.png', False, 'Amount due: 68 EUR')
        ], photos
        await document_check.evaluate("(el) => el.scrollIntoView({block: 'start'})")
        await page.screenshot(path=str(OUTPUT / 'tools-check-unreadable-photo.png'))
        await page.locator('#apps-back').click()
        await page.locator('#tool-images-open').click()
        await page.locator('#image-prompt').wait_for()
        assert await page.locator('.topbar').evaluate('(el) => el.getBoundingClientRect().top') >= 0
        # Verify local HTML assets are embedded and traversal/external URLs are untouched.
        result=await page.evaluate('''async () => {
          const {inlineWorkspaceImages}=await import('/viewers.js');
          const seen=[];
          const html=await inlineWorkspaceImages('<img src="assets/a.png"><img src="../escape.png"><img src="https://host/a.png">','index.html',async path=>{seen.push(path);return 'data:image/png;base64,test';});
          return {seen,html};
        }''')
        assert result['seen']==['assets/a.png'],result
        assert 'data:image/png;base64,test' in result['html']

        await page.locator('[data-view=library]').click()
        await page.locator('.library-card').first.wait_for()
        missing = page.locator('.library-card').filter(has_text='Moved page')
        await missing.get_by_text('File moved or missing', exact=True).wait_for()
        assert await missing.locator('[data-library-open]').count() == 0
        await missing.get_by_role('button', name='Open folder').click()
        await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='reveal_library_file'&&c.args.relPath==='moved.html')")
        await page.screenshot(path=str(OUTPUT / 'library.png'))
        deck = page.locator('.library-card').filter(has_text='Your big headline')
        await deck.get_by_role('button', name='Open', exact=True).click()
        await page.locator('#slides-preview-frame').wait_for()
        await page.wait_for_function("window.__test.calls.filter(c=>c.cmd==='read_photo_slides_html').length>=2")
        await page.locator('[data-view=library]').click()
        origin = page.locator('.library-card').filter(has_text='brief.md')
        await origin.locator('[data-library-conversation]').click()
        await page.wait_for_function("window.__test.calls.filter(c=>c.cmd==='load_session_cmd').at(-1)?.args.id===window.__test.libraryConversation")
        await page.locator('.inline-edit-card .inline-edit-head').first.wait_for()
        await page.locator('[data-view=connectors]').click()
        await page.locator('#conn-pick-ws').wait_for()
        await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='refresh_mcp_servers')")
        await page.locator('[data-view=models]').click()
        models_text = await page.locator('#view-models').inner_text()
        for jargon in ('GGUF', 'Q4', 'Q2_0', 'OpenAI', 'llama-server'):
            assert jargon not in models_text, (jargon, models_text)
        # Discover tab fetches trending models and Scan ~/Models invokes scanner command.
        await page.locator('[data-mfilter="discover"]').click()
        await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='discover_models_cmd')")
        await page.locator('#view-models').get_by_text('Ternary-Bonsai-2.5-27B', exact=True).wait_for()
        await page.locator('#models-own summary').click()
        await page.locator('#ws-scan-models').click()
        await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='scan_user_models_folder')")
        await page.locator('[data-mfilter="all"]').click()
        await page.locator('#ws-ext-url').evaluate('(el) => { el.closest("details").open = true; }')
        await page.locator('#ws-ext-url').fill('https://models.example.com/v1')
        await page.locator('#ws-ext-name').fill('shared-qwen')
        await page.locator('#ws-ext-key').fill('sk-smoke-remote')
        await page.locator('#ws-ext-notice').get_by_text('Leaves this computer', exact=False).wait_for()
        await page.locator('#ws-ext-notice').get_by_text('may incur provider cost', exact=False).wait_for()
        await page.locator('#ws-ext-remote').check()
        await page.locator('#ws-ext-use').click()
        await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='set_external_endpoint'&&c.args.confirmRemote===true&&c.args.apiKey==='sk-smoke-remote')")
        await page.locator('#model-pill-label').get_by_text('shared-qwen · Leaves this computer · may incur provider cost', exact=True).wait_for()
        await page.locator('[data-view=chat]').click()
        await page.locator('#telemetry-left').get_by_text('Leaves this computer', exact=False).wait_for()
        # Switcher lets you jump back to built-in local AI in one click.
        await page.locator('#model-pill-btn').click()
        await page.locator('#switcher-discover').wait_for()
        await page.locator('#switcher-use-builtin').click()
        await page.locator('#model-pill-label').get_by_text('Test local model', exact=False).wait_for()
        await page.locator('[data-view=models]').click()
        await page.locator('#models-setup-btn').click()
        await page.locator('#welcome-existing').click()
        existing_text = await page.locator('#welcome-overlay').inner_text()
        assert 'OpenAI' not in existing_text and 'Ollama' in existing_text and 'LM Studio' in existing_text, existing_text
        await page.locator('#welcome-back').click()
        await page.locator('#welcome-start').wait_for()
        await page.screenshot(path=str(OUTPUT / 'setup.png'))
        await page.locator('#welcome-start').click()
        await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='setup_local_ai')")
        await page.evaluate("window.__test.finishSetup()")
        await page.locator('#welcome-overlay').wait_for(state='hidden')
        # Damaged model shows Repair button and recovers cleanly.
        await page.evaluate("window.__test.includeDamaged = true")
        await page.locator('[data-view=chat]').click()
        await page.locator('[data-view=models]').click()
        await page.locator('[data-repair-model="broken-9b"]').wait_for()
        await page.locator('[data-repair-model="broken-9b"]').click()
        await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='download_catalog_model'&&c.args.modelId==='broken-9b')")
        assert not errors,errors
        await first_run(browser, port)
        await second_launch(browser, port)
        await side_panel(browser, port)
        await job_chats_stay_closed(browser, port)
        await home_activity(browser, port)
        await screens_during_a_reply(browser, port)
        await typed_text_stays(browser, port)
        await cancel_a_discover_download(browser, port)
        await one_button_voice(browser, port)
        await keelbot_jobs(browser, port)
        await keelbot_schedules(browser, port)
        await keyboard_and_small_window(browser, port)
        await text_size_reaches_every_text(browser, port)
        await github_account(browser, port)
        await search_service(browser, port)
        await acp_code_mode(browser, port)
        await open_apps_at_minimum_size(browser, port)
        sample = await new_page(browser, port)
        await sample.locator('[data-view=work]').click()
        await sample.get_by_role('button', name='Try with sample files').click()
        await sample.locator('#workspace-pill-label').get_by_text('Sample Work').wait_for()
        assert await sample.evaluate("window.__test.calls.some(c=>c.cmd==='set_workspace_folder' && c.args.path==='/test/Sample Work' && c.args.sessionId)")
        await sample.close()
        limited = await new_page(browser, port)
        await limited.evaluate("window.__test.codeExecution = {can_run_commands:false,sandbox:'none',notice:'Shell commands are off on this Mac until a confined Keel CLI is installed. You can still inspect files and propose edits.'}")
        await limited.locator('[data-view=code]').click()
        await limited.locator('#harness-pill-label').get_by_text('Engine: Inspect & propose', exact=True).wait_for()
        await limited.locator('#code-boundary-notice').get_by_text('inspect files and propose edits', exact=False).wait_for()
        await limited.close()
        paused = await new_page(browser, port, first_run=True)
        await paused.locator('#welcome-size').click()
        await paused.locator('#welcome-start').click()
        await paused.get_by_role('button', name='Pause download').click()
        await paused.get_by_role('heading', name='Continue when you’re ready.').wait_for()
        await paused.screenshot(path=str(OUTPUT / 'first-run-paused.png'))
        await paused.get_by_role('button', name='Resume download').click()
        await paused.wait_for_function("window.__test.calls.filter(c=>c.cmd==='setup_local_ai' && c.args.modelId==='bonsai-4b').length === 2")
        await paused.evaluate('window.__test.finishSetup()')
        await paused.locator('#welcome-overlay').wait_for(state='hidden')
        assert not paused.errors, paused.errors
        await paused.close()
        await document_check_actions_at_minimum_size(browser, port)
        await download_queue_flow(browser, port)
        print('PASS: first-run welcome and setup (progress, queued first question, error and skip), launch wake-up, attachments, source preview, saved preferences, projects, thread rename/pin/search, Chat/Work/Code, file approval, Library, Images, safe HTML previews, download queue; no browser errors.')
        await browser.close()

async def download_queue_flow(browser, port):
    page = await new_page(browser, port)
    await page.evaluate("window.__test.includeQueueModels = true")
    await page.locator('[data-view=models]').click()
    await page.locator('[data-dl-model="q-alpha"]').wait_for()
    await page.locator('[data-dl-model="q-alpha"]').click()
    await page.locator('[data-dl-model="q-beta"]').click()
    await page.locator('[data-dl-model="q-gamma"]').click()
    queue_card = page.locator('#models-download-queue')
    await queue_card.wait_for()
    await queue_card.get_by_text('Downloading Alpha 2B · 2 more queued', exact=True).wait_for()
    await queue_card.get_by_text('Alpha 2B', exact=True).wait_for()
    await queue_card.get_by_text('Gamma 9B', exact=True).wait_for()
    await queue_card.locator('[data-queue-up="q-gamma"]').click()
    await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='prioritize_model_download'&&c.args.modelId==='q-gamma')")
    await page.locator('#dl-queue-toggle-pause').click()
    await page.locator('#dl-queue-toggle-pause').get_by_text('Resume queue', exact=True).wait_for()
    await page.locator('#dl-queue-toggle-pause').click()
    await page.locator('#dl-queue-toggle-pause').get_by_text('Pause queue', exact=True).wait_for()
    await queue_card.locator('[data-queue-cancel="q-beta"]').click()
    await page.wait_for_function("window.__test.calls.some(c=>c.cmd==='cancel_model_download'&&c.args.modelId==='q-beta')")
    assert 'Beta 4B' not in await queue_card.inner_text()
    assert not page.errors, page.errors
    await page.close()

async def document_check_actions_at_minimum_size(browser, port):
    page = await new_page(browser, port)
    await page.set_viewport_size({'width': 880, 'height': 600})
    await page.locator('[data-view=tools]').click()
    await page.locator('#tool-decide-open').click()
    run = page.locator('#check-run')
    assert await run.is_disabled()
    await page.locator('#check-pick-files').click()
    await page.get_by_text('brief.txt', exact=False).wait_for()
    await page.locator('#document-check-host').evaluate("(el) => el.scrollIntoView({block: 'start'})")

    run_box = await run.bounding_box()
    assert 48 <= run_box['y'] < 160, run_box
    await page.screenshot(path=str(OUTPUT / 'tools-run-document-check-compact.png'))
    await page.evaluate('window.__test.holdDocumentCheck = true')
    await run.press('Enter')
    await page.wait_for_function('Boolean(window.__test.documentCheck)')
    await page.wait_for_function("document.activeElement.id === 'check-stop'")
    await page.evaluate("""() => window.__test.emit('keel://document-check-progress', {
        run_id:'previous-run', document_index:1, document_total:2, question_index:1, question_total:3
    })""")
    assert await page.locator('#check-progress').inner_text() == 'Checking documents…'
    await page.evaluate("""() => window.__test.emit('keel://document-check-progress', {
        run_id:window.__test.documentCheck.id, document_index:2, document_total:2,
        question_index:3, question_total:3
    })""")
    await page.get_by_text('Document 2 of 2 · Question 3 of 3', exact=True).wait_for()
    assert await page.locator('#check-stop').evaluate('(el) => el === document.activeElement')

    await page.locator('#view-tools').evaluate('(el) => el.scrollBy(0, 350)')
    stop = page.locator('#check-stop')
    stop_box = await stop.bounding_box()
    assert 48 <= stop_box['y'] < 160, stop_box
    print(f"Compact Check Documents: Run y={run_box['y']:.0f}, Stop y={stop_box['y']:.0f} after scrolling.")
    await page.screenshot(path=str(OUTPUT / 'tools-stop-document-check-compact.png'))
    await stop.press('Enter')
    await page.get_by_text('Document check stopped.', exact=True).wait_for()
    await page.wait_for_function("document.activeElement.id === 'check-run'")
    assert await run.is_enabled()
    assert not page.errors, page.errors
    await page.close()

if __name__ == '__main__':
    server = ThreadingHTTPServer(('127.0.0.1', 0), partial(SimpleHTTPRequestHandler, directory=str(ROOT / 'ui')))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        asyncio.run(main(server.server_port))
        print(f'Screenshots: {OUTPUT}')
    finally:
        server.shutdown()
