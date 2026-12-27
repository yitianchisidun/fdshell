"""Serve only the fdshell prototype on localhost. Stop with Ctrl+C."""

import hashlib
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

PAGE = Path(__file__).resolve().parents[1] / "docs" / "prototype.html"
HOST = "127.0.0.1"
PORT = 49317
SCRIPT = """
<script>
const snapshot = '__VERSION__';
const stamp = document.createElement('button');
stamp.style.cssText = 'font-size:12px;padding:0 6px;min-height:24px';
stamp.textContent = '实时预览';
stamp.title = '本机实时预览 · ' + snapshot;
document.querySelector('footer').append(stamp);
function reopen(){
  const index=services.indexOf(current);
  const key=isActivity()?'audit':overview?'list-'+categories.indexOf(section):index+'-'+current.item;
  location.replace('/?view='+key+'&v='+Date.now());
}
stamp.onclick=()=>{
  if(!dirty()||confirm('重新载入会清除本页临时内容，继续吗？'))reopen();
};
function dirty(){
 return document.querySelector('dialog[open]')||opened.some(t=>t.dirty||t.draft||t.redisText||t.line||t.history?.length>11)
 ||services.some(s=>s.temporary||s.files||s.models||s.passwordMode)||jobs.length||notebook.length||document.querySelector('#query').value;
}
const [view,idx]=(new URLSearchParams(location.search).get('view')||'3-0').split('-');
if(view==='audit')openTab(activityTab);
else if(view==='list')showList(categories[Number(idx)]||'全部');
else if(services[Number(view)]){const s=services[Number(view)];s.item=s.items[idx]?Number(idx):0;switchTo(s)}
async function poll(){
 try{
  const response=await fetch('/version',{cache:'no-store'});
  if(!response.ok)throw Error();
  if(await response.text()!==snapshot){
   if(!dirty()){reopen();return}
   stamp.textContent='新版可用 · 点击更新';
  }else stamp.textContent='实时预览';
 }catch{stamp.textContent='预览已暂停'}
 setTimeout(poll,1800);
}
setTimeout(poll,1800);
</script>"""


class Preview(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.headers.get("Host") != f"{HOST}:{PORT}":
            self.send_error(403)
            return
        route = self.path.split("?", 1)[0]
        if route not in ("/", "/version"):
            self.send_error(404)
            return
        content = PAGE.read_text(encoding="utf-8")
        if "</html>" not in content:
            self.send_error(503)
            return
        version = hashlib.sha256(content.encode()).hexdigest()[:12]
        if route == "/version":
            data = version.encode()
            mime = "text/plain"
        else:
            content = content.replace(
                "font-src data:;", "connect-src 'self'; font-src data:;"
            )
            data = content.replace(
                "</body>", SCRIPT.replace("__VERSION__", version) + "</body>"
            ).encode()
            mime = "text/html"
        self.send_response(200)
        self.send_header("Content-Type", mime + "; charset=utf-8")
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Frame-Options", "DENY")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, format, *args):
        return


if __name__ == "__main__":
    with ThreadingHTTPServer((HOST, PORT), Preview) as server:
        try:
            server.timeout = 2
            deadline = time.monotonic() + 3600
            while time.monotonic() < deadline:
                server.handle_request()
        except KeyboardInterrupt:
            pass
