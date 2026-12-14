//! The self-contained, mobile-first web page served to phones.

use crate::names::{html_escape, human_size};

pub struct PageItem {
    pub name: String,
    /// Relative link (already percent-encoded).
    pub href: String,
    /// e.g. "3.4 MB" or "Folder · 12 files · 40 MB".
    pub detail: String,
    pub is_dir: bool,
}

pub struct Page<'a> {
    pub device: &'a str,
    pub items: &'a [PageItem],
    /// Link for "Download all" (None when there is nothing worth zipping).
    pub all_href: Option<String>,
    pub receiving: bool,
    pub max_upload: u64,
}

const CSS: &str = r#"
*{box-sizing:border-box;-webkit-tap-highlight-color:transparent}
html{-webkit-text-size-adjust:100%}
body{margin:0;background:#171717;color:#ededed;font:16px/1.4 -apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,"Noto Sans","Noto Sans Georgian",sans-serif;padding:env(safe-area-inset-top) env(safe-area-inset-right) env(safe-area-inset-bottom) env(safe-area-inset-left)}
main{max-width:640px;margin:0 auto;padding:20px 16px 40px}
header{display:flex;align-items:center;gap:14px;margin:8px 0 20px}
.logo{width:48px;height:48px;border-radius:12px;background:#1f1f1f;border:1px solid #2e2e2e;display:flex;align-items:center;justify-content:center;flex:none}
h1{font-size:20px;margin:0;font-weight:600;word-break:break-word}
.sub{color:#9a9a9a;font-size:14px;margin-top:2px}
h2{font-size:13px;text-transform:uppercase;letter-spacing:.06em;color:#9a9a9a;margin:26px 4px 10px;font-weight:600}
.card{background:#1f1f1f;border:1px solid #2e2e2e;border-radius:8px}
.list{list-style:none;margin:0;padding:0}
.row{display:flex;align-items:center;gap:12px;padding:12px 12px 12px 14px;border-top:1px solid #2e2e2e;min-height:64px}
.row:first-child{border-top:0}
.ico{width:40px;height:40px;border-radius:8px;background:#262626;display:flex;align-items:center;justify-content:center;flex:none;font-size:11px;font-weight:700;color:#5fb2f7;text-transform:uppercase;overflow:hidden}
.ico.dir{color:#f0c060}
.meta{flex:1;min-width:0}
.name{word-break:break-word;overflow-wrap:anywhere}
.size{color:#9a9a9a;font-size:13px;margin-top:2px}
.btn{display:inline-flex;align-items:center;justify-content:center;gap:8px;min-height:44px;min-width:44px;padding:0 16px;border-radius:8px;border:1px solid #2e2e2e;background:#262626;color:#ededed;text-decoration:none;font:inherit;font-weight:600;cursor:pointer;flex:none}
.btn:active{background:#303030}
.btn.primary{background:#5fb2f7;border-color:#5fb2f7;color:#0d1620}
.btn.primary:active{background:#4a9be0}
.btn.wide{display:flex;width:100%;min-height:52px;margin-top:12px}
.drop{padding:22px 16px;text-align:center}
.drop.over{border-color:#5fb2f7;background:#1d2630}
.hint{color:#9a9a9a;font-size:14px;margin:10px 0 0}
input[type=file]{position:absolute;width:1px;height:1px;opacity:0;overflow:hidden}
.up{padding:12px 14px;border-top:1px solid #2e2e2e}
.up:first-child{border-top:0}
.uphead{display:flex;justify-content:space-between;gap:12px}
.upname{word-break:break-word;overflow-wrap:anywhere;min-width:0}
.upstate{color:#9a9a9a;font-size:13px;flex:none;white-space:nowrap}
.upstate.ok{color:#6fcf8f}.upstate.err{color:#f07070}
.bar{height:6px;background:#2e2e2e;border-radius:3px;margin-top:8px;overflow:hidden}
.bar>i{display:block;height:100%;width:0;background:#5fb2f7;transition:width .15s}
.bar.ok>i{background:#6fcf8f}.bar.err>i{background:#f07070}
#uploads:empty{display:none}
#uploads{margin-top:12px}
footer{color:#6f6f6f;font-size:13px;text-align:center;margin-top:28px}
.empty{padding:18px 14px;color:#9a9a9a}
"#;

const JS: &str = r#"
(function(){
var MAX=+document.body.getAttribute('data-max');
var pick=document.getElementById('pick');
if(!pick)return;
var list=document.getElementById('uploads');
var drop=document.getElementById('drop');
var queue=[],busy=false;
function human(n){var u=['B','KB','MB','GB','TB'],i=0;while(n>=1024&&i<u.length-1){n/=1024;i++}return (i?n.toFixed(n>=100?0:1):n)+' '+u[i]}
function add(f){
  var el=document.createElement('div');el.className='up';
  var h=document.createElement('div');h.className='uphead';
  var nm=document.createElement('div');nm.className='upname';nm.textContent=f.name;
  var st=document.createElement('div');st.className='upstate';st.textContent='Waiting · '+human(f.size);
  var bar=document.createElement('div');bar.className='bar';var fill=document.createElement('i');bar.appendChild(fill);
  h.appendChild(nm);h.appendChild(st);el.appendChild(h);el.appendChild(bar);list.appendChild(el);
  var item={f:f,st:st,bar:bar,fill:fill};
  if(MAX>0&&f.size>MAX){fail(item,'Too large (max '+human(MAX)+')');return}
  queue.push(item);next();
}
function fail(it,msg){it.st.textContent=msg;it.st.className='upstate err';it.bar.className='bar err';it.fill.style.width='100%'}
function next(){
  if(busy||!queue.length)return;busy=true;
  var it=queue.shift();
  var x=new XMLHttpRequest();
  x.open('POST','upload');
  x.setRequestHeader('X-File-Size',String(it.f.size));
  x.upload.onprogress=function(e){if(e.lengthComputable){var p=Math.min(100,Math.round(e.loaded/e.total*100));it.fill.style.width=p+'%';it.st.textContent=p+'%'}};
  x.onload=function(){
    if(x.status===200){it.st.textContent='Sent ✓';it.st.className='upstate ok';it.bar.className='bar ok';it.fill.style.width='100%'}
    else if(x.status===413){fail(it,'Too large')}
    else if(x.status===507){fail(it,'PC disk is full')}
    else{fail(it,'Failed ('+x.status+')')}
    busy=false;next();
  };
  x.onerror=x.onabort=function(){fail(it,'Connection lost');busy=false;next()};
  it.st.textContent='0%';
  var fd=new FormData();fd.append('file',it.f,it.f.name);
  x.send(fd);
}
pick.addEventListener('change',function(){var fs=pick.files;for(var i=0;i<fs.length;i++)add(fs[i]);pick.value=''});
['dragenter','dragover'].forEach(function(t){drop.addEventListener(t,function(e){e.preventDefault();drop.classList.add('over')})});
['dragleave','drop'].forEach(function(t){drop.addEventListener(t,function(e){e.preventDefault();drop.classList.remove('over')})});
drop.addEventListener('drop',function(e){var fs=e.dataTransfer&&e.dataTransfer.files;if(fs)for(var i=0;i<fs.length;i++)add(fs[i])});
window.addEventListener('beforeunload',function(e){if(busy||queue.length){e.preventDefault();e.returnValue=''}});
})();
"#;

const LOGO: &str = r##"<svg width="26" height="26" viewBox="0 0 24 24" fill="none" stroke="#5fb2f7" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/><path d="M12 10v6M9 13l3 3 3-3"/></svg>"##;

const DOWNLOAD_ICON: &str = r#"<svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 4v11M7 10l5 5 5-5M5 20h14"/></svg>"#;

fn badge(name: &str, is_dir: bool) -> String {
    if is_dir {
        return r##"<div class="ico dir"><svg width="22" height="22" viewBox="0 0 24 24" fill="#f0c060" aria-hidden="true"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/></svg></div>"##.to_string();
    }
    let ext = crate::names::ext_lower(name);
    let ext: String = ext.chars().take(4).collect();
    format!(r#"<div class="ico">{}</div>"#, html_escape(if ext.is_empty() { "file" } else { &ext }))
}

pub fn render(p: &Page) -> String {
    let device = html_escape(p.device);
    let mut html = String::with_capacity(8 * 1024 + p.items.len() * 600);
    html.push_str("<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">");
    html.push_str("<meta name=\"viewport\" content=\"width=device-width,initial-scale=1,viewport-fit=cover\">");
    html.push_str("<meta name=\"referrer\" content=\"no-referrer\">");
    html.push_str("<meta name=\"color-scheme\" content=\"dark\"><meta name=\"theme-color\" content=\"#171717\">");
    html.push_str("<meta name=\"format-detection\" content=\"telephone=no\">");
    html.push_str(&format!("<title>{device} \u{2014} explorer-io</title><style>{CSS}</style></head>"));
    html.push_str(&format!("<body data-max=\"{}\"><main>", p.max_upload));

    let subtitle = match (p.items.is_empty(), p.receiving) {
        (false, true) => "Download files or send files to this PC",
        (false, false) => "Shared files",
        (true, true) => "Send files to this PC",
        (true, false) => "Nothing shared",
    };
    html.push_str(&format!(
        "<header><div class=\"logo\">{LOGO}</div><div><h1>{device}</h1><div class=\"sub\">{subtitle}</div></div></header>"
    ));

    if !p.items.is_empty() {
        html.push_str(&format!(
            "<h2>{} {}</h2><div class=\"card\"><ul class=\"list\">",
            p.items.len(),
            if p.items.len() == 1 { "item" } else { "items" }
        ));
        for it in p.items {
            let name = html_escape(&it.name);
            let href = html_escape(&it.href);
            html.push_str(&format!(
                "<li class=\"row\">{}<div class=\"meta\"><div class=\"name\">{name}</div><div class=\"size\">{}</div></div>\
                 <a class=\"btn primary\" href=\"{href}\" download aria-label=\"Download {name}\">{DOWNLOAD_ICON}</a></li>",
                badge(&it.name, it.is_dir),
                html_escape(&it.detail),
            ));
        }
        html.push_str("</ul></div>");
        if let Some(all) = &p.all_href {
            html.push_str(&format!(
                "<a class=\"btn wide\" href=\"{}\" download>{DOWNLOAD_ICON}Download all (ZIP)</a>",
                html_escape(all)
            ));
        }
    }

    if p.receiving {
        let limit = if p.max_upload > 0 {
            format!(" Up to {} per file.", human_size(p.max_upload))
        } else {
            String::new()
        };
        html.push_str("<h2>Send to this PC</h2>");
        html.push_str(&format!(
            "<div class=\"card drop\" id=\"drop\"><label class=\"btn primary wide\" style=\"margin-top:0\" for=\"pick\">\
             <svg width=\"20\" height=\"20\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2.2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\"><path d=\"M12 20V9M7 14l5-5 5 5M5 4h14\"/></svg>\
             Choose files</label><input type=\"file\" id=\"pick\" multiple>\
             <p class=\"hint\">Photos, videos or any files. They are saved on {device}.{limit}</p></div>"
        ));
        html.push_str("<div class=\"card\" id=\"uploads\"></div>");
    }

    html.push_str("<footer>Keep this page open until transfers finish.<br>Shared with explorer-io</footer>");
    html.push_str(&format!("</main><script>{JS}</script></body></html>"));
    html
}

/// The Content-Security-Policy for the page: no external anything.
pub const CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; \
                       img-src data:; connect-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'";
