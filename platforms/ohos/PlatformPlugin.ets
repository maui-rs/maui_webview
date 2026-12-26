import { common } from '@kit.AbilityKit'
import { UIContext } from '@kit.ArkUI'
import { webview } from '@kit.ArkWeb'
import { util } from '@kit.ArkTS'
import { image } from '@kit.ImageKit'
import fs from '@ohos.file.fs'
import print from '@ohos.print'
import arkUrl from "@ohos.url"

interface Cookie {
  name: string
  value: string
  domain: string
  path: string
  secure?: boolean
  httpOnly?: boolean
}
interface ResourceInfo {url:string,token:string,method:string}
interface LocalResource { mime: string, body: string }
interface Decision {
  token?:string
  origin?:string
  type?:string
  message?:string
  initial?:string
  accept?:string[]
  multiple?:boolean
  capture?:boolean
  resources?:string[]
}
interface Scroll { x:number, y:number }
type Answer = boolean | string | string[] | null
type Complete = (answer:Answer)=>void
const base64 = new util.Base64Helper()
interface Request {
  resources:Record<string,LocalResource>
  customSchemes:string[]
  allowPopups:boolean
  blockedPrefixes:string[]
  interceptDialogs:boolean
  requestPermissions:boolean
  interceptFiles:boolean
  enabled:boolean
  horizontal:boolean
  vertical:boolean
  mode:number
  name:string
  token:string
  value:Answer | LocalResource
  background:number[]
  id: number
  op: string
  rect: number[]
  clip?: number[]
  layer?: number
  focused?: boolean
  width:number
  height:number
  url: string
  html: string
  base?: string
  source: string
  headers: Record<string,string>
  body?: number[]
  index: number
  factor: number
  cookie: Cookie
  userAgent?: string
  javascript: boolean
  mediaRequiresGesture: boolean
  enableZoom: boolean
  start: string
  end: string
  messageOrigins: string[]
  navigationOrigins: string[]
}
interface History { current: number, entries: string[] }
interface Incoming { kind: string, data: Object }
interface Waiter { resolve: (item: Incoming) => void, reject: (error: Error) => void }
const key = 'rs.maui.webview.sessions'
const sessions = new Map<number, Session>()
@Observed
class Session {
  options: Request
  private states:Map<string,Uint8Array>=new Map<string,Uint8Array>()
  private decisions:Map<string,Complete>=new Map<string,Complete>()
  scripts:boolean=true
  popups:boolean=false
  private tasks:Map<string,WebResourceResponse>=new Map<string,WebResourceResponse>()
  horizontal:boolean=true
  vertical:boolean=true
  gesture:boolean=true
  zoomEnabled:boolean=true
  menu:boolean=true
  over:OverScrollMode=OverScrollMode.NEVER
  background:number=0xffffffff
  fullscreen:FullScreenExitHandler | undefined=undefined
  color(c:number[]):void {
    this.background=c[3]*0x1000000+c[0]*0x10000+c[1]*0x100+c[2]
  }
  snapshot(op:string, id:string):void {
    if (op==='saveState') {
      if(this.states.size>=16) throw new Error('Too many navigation snapshots')
      this.states.set(id,this.control.serializeWebState())
    } else if (op==='restoreState') {
      const state=this.states.get(id)
      if (!state) throw new Error('Snapshot expired')
      this.cancel()
      this.control.restoreWebState(state)
    } else this.states.delete(id)
  }
  cancel():void {
    this.decisions.forEach((done:Complete)=>done(null))
    this.decisions.clear()
  }
  request(kind:string,info:Decision,done:Complete):void {
    if(this.closed||this.decisions.size>=32){done(null);return}
    const key=util.generateRandomUUID()
    this.decisions.set(key,done)
    info.token=key
    this.push(kind,info)
    setTimeout(()=>{
      const expire=this.decisions.get(key)
      if(expire){ this.decisions.delete(key); expire(null) }
    },30000)
  }
  answer(key:string,value:Answer):void{
    const done=this.decisions.get(key)
    if(!done)throw new Error('Request expired')
    this.decisions.delete(key)
    done(value)
  }
  dialog(type:string,url:string,text:string,result:JsResult,initial?:string):boolean{
    if(!this.options.interceptDialogs)return false
    const data:Decision={type:type,origin:url,message:text,initial:initial}
    this.request('dialog',data,(value:Answer)=>{
      if(type==='prompt' && typeof value==='string')result.handlePromptConfirm(value)
      else if(value===true && type!=='prompt')result.handleConfirm()
      else result.handleCancel()
    })
    return true
  }
  custom(url:string):boolean {
    return this.options.customSchemes.some((scheme:string):boolean=>url.startsWith(scheme+'://local/'))
  }
  respond(token:string,item:LocalResource | null):void{
    const task=this.tasks.get(token)
    if(!task)throw new Error('Resource request expired')
    this.tasks.delete(token)
    task.setResponseCode(item?200:404)
    task.setResponseMimeType(item?item.mime:'text/plain')
    task.setReasonMessage(item?'OK':'Not found')
    task.setResponseData(item?base64.decodeSync(item.body).buffer as ArrayBuffer:new ArrayBuffer(0))
    task.setResponseIsReady(true)
  }
  intercept(request:WebResourceRequest):WebResourceResponse | null{
    const url=request.getRequestUrl()
    const block=this.options.blockedPrefixes.some((p:string):boolean=>url.startsWith(p))
    const item=this.options.resources[url]
    if(!block && !item && this.custom(url) && this.tasks.size<32){
      const task=new WebResourceResponse()
      task.setResponseIsReady(false)
      const token=util.generateRandomUUID()
      this.tasks.set(token,task)
      const info:ResourceInfo={token:token,url:url,method:request.getRequestMethod()}
      this.push('resource',info)
      setTimeout(()=>{if(this.tasks.has(token)) this.respond(token,null)},15000)
      return task
    }
    if(!block && !item)return null
    const response=new WebResourceResponse()
    response.setResponseMimeType(block?'text/plain':item.mime)
    response.setResponseCode(block?403:200)
    response.setReasonMessage(block?'Blocked':'OK')
    response.setResponseData(block?new ArrayBuffer(0):base64.decodeSync(item.body).buffer as ArrayBuffer)
    return response
  }
  control: webview.WebviewController = new webview.WebviewController()
  x: number = 0
  y: number = 0
  clipX: number=0
  clipY: number=0
  clipWidth: number=0
  clipHeight: number=0
  layer: number=0
  visible:boolean=false
  width: number = 0
  height: number = 0
  zoom: number = 1
  events: Incoming[] = []
  waiting: Waiter[] = []
  attached: () => void = () => {}
  ready: Promise<void>
  closed: boolean = false
  constructor(options: Request) {
    this.options = options
    this.scripts=options.javascript
    this.popups=options.allowPopups
    this.gesture=options.mediaRequiresGesture
    this.zoomEnabled=options.enableZoom
    this.color(options.background)
    this.ready = new Promise<void>((resolve: () => void) => { this.attached = resolve })
  }
  push(kind: string, data: Object): void {
    const item: Incoming = { kind: kind, data: data }
    const waiter = this.waiting.shift()
    if (waiter) waiter.resolve(item)
    else {
      if (this.events.length >= 128) this.events.shift()
      this.events.push(item)
    }
  }
  postMessage(raw: string): void {
    if (raw.length > 1048576) return
    try {
      const origin = new arkUrl.URL(this.control.getUrl()).origin
      if (!this.options.messageOrigins.includes(origin)) return
      const event = JSON.parse(raw) as Incoming
      if (event.kind === 'message' || event.kind === 'console') this.push(event.kind, event.data)
    } catch (_) {}
  }
  permits(url: string): boolean {
    if(this.options.resources[url]||this.custom(url))return true
    if(this.options.blockedPrefixes.some((p:string):boolean=>url.startsWith(p)))return false
    if (url === 'about:blank' || url.startsWith('data:text/html')) return true
    if (!url.startsWith('https://') && !url.startsWith('http://')) return false
    const origins = this.options.navigationOrigins
    return !origins.length || origins.includes(new arkUrl.URL(url).origin)
  }
  stop(): void {
    this.closed = true
    this.cancel()
    this.states.clear()
    for (const key of Array.from(this.tasks.keys())) this.respond(key,null)
    this.attached()
    for (const waiter of this.waiting) waiter.reject(new Error('WebView closed'))
    this.waiting = []
  }
}
@Component
struct WebSurface {
  @ObjectLink session: Session
  build() {
    Stack({alignContent:Alignment.TopStart}) {
    Web({ src: '', controller: this.session.control })
      .width(Math.max(1, this.session.width)).height(Math.max(1, this.session.height))
      .position({ x: -this.session.clipX, y: -this.session.clipY })
      .visibility(this.session.visible ? Visibility.Visible : Visibility.Hidden)
      .fileAccess(false).domStorageAccess(true).javaScriptAccess(this.session.scripts)
      .allowWindowOpenMethod(this.session.popups)
      .mediaPlayGestureAccess(this.session.gesture)
      .zoomAccess(this.session.zoomEnabled)
      .backgroundColor(this.session.background)
      .overScrollMode(this.session.over)
      .horizontalScrollBarAccess(this.session.horizontal)
      .verticalScrollBarAccess(this.session.vertical)
      .onContextMenuShow(():boolean=>!this.session.menu)
      // ArkWeb forwards the request normally when the callback returns null.
      .onInterceptRequest(e=>this.session.intercept(e.request) as WebResourceResponse)
      .onWindowExit(()=>this.session.push('closeRequested',true))
      .onRenderExited(()=>this.session.push('terminated',true))
      .onFullScreenEnter(e=>{this.session.fullscreen=e.handler;this.session.push('fullscreen',true)})
      .onFullScreenExit(()=>{this.session.fullscreen=undefined;this.session.push('fullscreen',false)})
      .onAlert(e=>this.session.dialog('alert',e.url,e.message,e.result))
      .onConfirm(e=>this.session.dialog('confirm',e.url,e.message,e.result))
      .onPrompt(e=>this.session.dialog('prompt',e.url,e.message,e.result,e.value))
      .onShowFileSelector(e=>{
        if(!this.session.options.interceptFiles)return false
        const selector=e.fileSelector
        const info:Decision={accept:selector.getAcceptType(),multiple:selector.getMode()===FileSelectorMode.FileOpenMultipleMode,capture:selector.isCapture()}
        this.session.request('fileChooser',info,(paths:Answer)=>{
          const files=Array.isArray(paths)?(paths as string[]).filter((path:string):boolean=>path.startsWith('file://')):[]
          e.result.handleFileList(files)
        })
        return true
      })
      .onPermissionRequest(e=>{
        const req=e.request
        const origin=new arkUrl.URL(req.getOrigin()).origin
        const items=req.getAccessibleResource()
        const safe=items.every((name:string):boolean=>name===ProtectedResourceType.VIDEO_CAPTURE||name===ProtectedResourceType.AUDIO_CAPTURE)
        if(!this.session.options.requestPermissions||!safe||!this.session.options.messageOrigins.includes(origin)){req.deny();return}
        const info:Decision={origin:origin,resources:items}
        this.session.request('permission',info,(value:Answer)=>{if(value===true)req.grant(items);else req.deny()})
      })
      .onScroll(e=>{const position:Scroll={x:e.xOffset,y:e.yOffset};this.session.push('scroll',position)})
      .javaScriptOnDocumentStart([{ script: this.session.options.start, scriptRules: ['*'] }])
      .javaScriptOnDocumentEnd([{ script: this.session.options.end, scriptRules: ['*'] }])
      .javaScriptProxy({ object: this.session, name: 'mauiNative', methodList: ['postMessage'], controller: this.session.control })
      .onControllerAttached(() => {
        if (this.session.options.userAgent) this.session.control.setCustomUserAgent(this.session.options.userAgent)
        this.session.attached()
      })
      .onLoadIntercept(e => {
        if (!e || !e.data.isMainFrame()) return false
        const url = e.data.getRequestUrl()
        const permit = this.session.permits(url)
        this.session.push(permit ? 'navigation' : 'blocked', url)
        return !permit
      })
      .onPageBegin(e => { this.session.cancel(); if (e) this.session.push('started', e.url) })
      .onPageEnd(e => { if (e) this.session.push('finished', e.url) })
      .onTitleReceive(e => { if (e) this.session.push('title', e.title) })
      .onProgressChange(e => { if (e) this.session.push('progress', e.newProgress / 100) })
      .onDownloadStart(e => { if (e) this.session.push('download', e.url) })
      .onErrorReceive(e => { if (e) this.session.push('error', e.error.getErrorInfo()) })
    }.width(Math.max(1,this.session.clipWidth)).height(Math.max(1,this.session.clipHeight))
      .clip(true).position({x:this.session.x+this.session.clipX,y:this.session.y+this.session.clipY})
      .zIndex(this.session.layer).hitTestBehavior(this.session.visible ? HitTestMode.Default : HitTestMode.None)
  }
}
@Component
struct Browsers {
  @StorageLink('rs.maui.webview.sessions') items: Session[] = []
  build() {
    ForEach(this.items, (item: Session) => {
      WebSurface({ session: item })
    }, (item: Session): string => item.options.id.toString())
  }
}
@Builder
export function MauiPluginView() { Browsers() }
export function detach(): void {
  sessions.forEach((session: Session) => session.stop())
  sessions.clear()
  AppStorage.setOrCreate<Session[]>(key, [])
}
export async function invoke(method: string, args: Object[], context: common.UIAbilityContext, ui: UIContext): Promise<Object | null> {
  const r = args[0] as Request
  if (r.op === 'create') {
    if (sessions.has(r.id)) return null
    sessions.set(r.id, new Session(r))
    AppStorage.setOrCreate(key, Array.from(sessions.values()))
    return null
  }
  const session = sessions.get(r.id)
  if (!session && r.op === 'close') return null
  if (!session) throw new Error('WebView closed')
  if (r.op === 'close') {
    session.stop()
    sessions.delete(r.id)
    AppStorage.setOrCreate(key, Array.from(sessions.values()))
    return null
  }
  if (r.op === 'viewport') {
    session.visible=false
    session.width=r.width
    session.height=r.height
    return null
  }
  if (r.op === 'place') {
    session.visible=r.rect[2]>0 && r.rect[3]>0
    session.x = r.rect[0]
    session.y = r.rect[1]
    session.width = r.rect[2]
    session.height = r.rect[3]
    const clip = r.clip ?? [0,0,session.width,session.height]
    session.clipX=clip[0]
    session.clipY=clip[1]
    session.clipWidth=clip[2]
    session.clipHeight=clip[3]
    session.layer=r.layer ?? 0
    if (r.focused && session.visible) session.control.requestFocus()
    return null
  }
  if (r.op === 'event') {
    const item = session.events.shift()
    if (item) return item
    return new Promise<Incoming>((resolve: (event: Incoming) => void, reject: (error: Error) => void) => {
      session.waiting.push({resolve, reject})
    })
  }
  await session.ready
  if (session.closed) throw new Error('WebView closed')
  const web = session.control
  switch (r.op) {
    case 'answer':session.answer(r.token,r.value as Answer);break
    case 'resource':session.respond(r.token,r.value as LocalResource | null);break
    case 'popups':session.popups=r.enabled;break
    case 'javascript':session.scripts=r.enabled;break
    case 'clearHistory':web.clearHistory();break
    case 'saveState':
    case 'restoreState':
    case 'forgetState':session.snapshot(r.op,String(r.token));break
    case 'muted':web.setAudioMuted(r.enabled);break
    case 'pause':web.pauseAllMedia();break
    case 'exitFullscreen':session.fullscreen?.exitFullScreen();break
    case 'mediaGesture':session.gesture=r.enabled;break
    case 'userAgent':web.setCustomUserAgent(typeof r.value==='string'?r.value:'');break
    case 'enableZoom':session.zoomEnabled=r.enabled;break
    case 'scrollbars':session.horizontal=r.horizontal;session.vertical=r.vertical;break
    case 'overscroll':session.over=r.mode===2?OverScrollMode.NEVER:OverScrollMode.ALWAYS;break
    case 'contextMenu':session.menu=r.enabled;break
    case 'background':session.color(r.background);break
    case 'print':{
      const adapter=web.createWebPrintDocumentAdapter(r.name)
      await print.print(r.name,adapter,{},context)
      break
    }
    case 'pdf': {
      const pdf=await web.createPdf({width:8.27,height:11.69,marginTop:0,marginBottom:0,marginLeft:0,marginRight:0})
      return pdf.pdfArrayBuffer()
    }
    case 'archive': {
      const file=context.cacheDir+'/'+util.generateRandomUUID()+'.mht'
      try {
        const path=await web.storeWebArchive(file,false)
        if(path!==file)throw new Error('Archive unavailable')
        const input=await fs.open(file,fs.OpenMode.READ_ONLY)
        try {
          const size=(await fs.stat(input.fd)).size
          const bytes=new ArrayBuffer(size)
          let offset=0
          while(offset<size){
            const chunk=new ArrayBuffer(Math.min(size-offset,1048576))
            const length=await fs.read(input.fd,chunk,{offset:offset,length:chunk.byteLength})
            if(!length)throw new Error('Incomplete archive')
            new Uint8Array(bytes).set(new Uint8Array(chunk,0,length),offset)
            offset+=length
          }
          return bytes
        }finally{await fs.close(input)}
      } finally { if(fs.accessSync(file))await fs.unlink(file) }
    }
    case 'screenshot':{
      // A viewport capture must not change the process-wide Web drawing policy.
      const pixels=await image.createPixelMapFromSurface(web.getSurfaceId())
      const packer=image.createImagePacker()
      try {
        const size=(await pixels.getImageInfo()).size
        if(size.width*size.height>16777216 || !size.width || !size.height)throw new Error('Invalid viewport dimensions')
        const bytes=await packer.packToData(pixels,{format:'image/png',quality:100})
        return bytes
      }finally{
        await pixels.release()
        await packer.release()
      }
    }
    case 'load': {
      const headers: webview.WebHeader[] = []
      for (const name of Object.keys(r.headers)) headers.push({headerKey: name, headerValue: r.headers[name]})
      if (args.length > 1) {
        if (headers.length) throw new Error('ArkWeb POST cannot include custom headers')
        web.postUrl(r.url, new Uint8Array(args[1] as ArrayBuffer))
      } else web.loadUrl(r.url, headers)
      break
    }
    case 'html': web.loadData(r.html, 'text/html', 'UTF-8', r.base ?? 'about:blank', r.base ?? 'about:blank'); break
    case 'url': return web.getUrl()
    case 'title': return web.getTitle()
    case 'eval': {
      const result = await web.runJavaScript(r.source)
      return result === 'undefined' || result === '' ? null : JSON.parse(result) as Object
    }
    case 'back': web.backward(); break
    case 'forward': web.forward(); break
    case 'stop': web.stop(); break
    case 'reload': web.refresh(); break
    case 'history': {
      const list = web.getBackForwardEntries()
      const response: History = { current: list.currentIndex, entries: [] }
      for (let i = 0; i < list.size; i++) response.entries.push(list.getItemAtIndex(i).historyUrl)
      return response
    }
    case 'go': {
      const list = web.getBackForwardEntries()
      if (r.index < 0 || r.index >= list.size) throw new Error('Invalid history index')
      web.backOrForward(r.index - list.currentIndex)
      break
    }
    case 'zoom': web.zoom(r.factor / session.zoom); session.zoom = r.factor; break
    case 'clearCache': web.removeCache(true); break
    case 'clearData':
      web.removeCache(true)
      webview.WebStorage.deleteAllData()
      webview.WebCookieManager.clearAllCookiesSync()
      break
    case 'cookies': {
      const cookies: Cookie[] = []
      const value = webview.WebCookieManager.fetchCookieSync(r.url)
      for (const item of value.split(';')) {
        const i = item.indexOf('=')
        if (i > 0) cookies.push({name:item.slice(0,i).trim(),value:item.slice(i+1),domain:new arkUrl.URL(r.url).hostname,path:'/'})
      }
      return cookies
    }
    case 'setCookie':
    case 'deleteCookie': {
      const c = r.cookie
      let value = c.name + '=' + c.value + '; Domain=' + c.domain + '; Path=' + c.path
      if (c.secure) value += '; Secure'
      if (c.httpOnly) value += '; HttpOnly'
      if (r.op === 'deleteCookie') value += '; Max-Age=0'
      webview.WebCookieManager.configCookieSync(r.url, value)
      break
    }
    default: throw new Error('Unsupported ArkWeb operation')
  }
  return null
}
