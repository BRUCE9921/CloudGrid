//! 云格桌面. A non-activating Composition surface on the shell's STA.
use crate::{
    app::App,
    state::{Page, State, What},
    win,
};
use serde_json::{json, Value as V};
use smooth_compose::{Align, Layer, Painter, TextStyle};
use smooth_core::{
    color::{rgb, Color},
    rect,
    store::write_atomic,
    Rect,
};
use smooth_platform::{apps, files, util};
use std::{
    cell::RefCell,
    collections::HashMap,
    fs,
    os::windows::fs::MetadataExt,
    path::PathBuf,
    time::{Duration, Instant},
};
use util::{hwnd, id};
use windows::{
    core::{w, Error, Interface, Result, HSTRING},
    Win32::{
        Foundation::*,
        System::{Com::*, LibraryLoader::GetModuleHandleW, Threading::*, WinRT::Composition::ICompositorDesktopInterop},
        UI::{Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
    UI::Composition::Desktop::DesktopWindowTarget,
};
const GROUP_COUNT: usize = 9;
const INBOX_GROUP: usize = 8;
const HOTKEY_ID: i32 = 0x4347;
const ATTACH_TIMER: usize = 5;
const EM_SETLIMITTEXT: u32 = 0x00C5;
const NAME_LIMIT: usize = 24;
const PANEL_BG: &str = "\0panel";
static AUTOSTART_CACHE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(2);

fn err(s: &str) -> Error {
    Error::new(E_FAIL, s)
}
fn guard_name(pid: u32) -> HSTRING {
    HSTRING::from(format!(r"Local\CloudGrid.Watch.{pid}"))
}
pub fn ready(pid: u32) -> Option<HANDLE> {
    unsafe { CreateEventW(None, true, true, &guard_name(pid)).ok() }
}
fn guarded() -> bool {
    unsafe {
        if let Ok(e) = OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, &guard_name(std::process::id())) {
            let _ = CloseHandle(e);
            true
        } else {
            false
        }
    }
}
fn explorer() -> Option<(isize, isize, u32)> {
    unsafe {
        let lookup = |h: HWND| -> Option<_> {
            let view = FindWindowExW(Some(h), None, w!("SHELLDLL_DefView"), None).ok()?;
            let list = FindWindowExW(Some(view), None, w!("SysListView32"), None).ok()?;
            let mut pid = 0;
            GetWindowThreadProcessId(list, Some(&mut pid));
            Some((id(h), id(list), pid))
        };
        if let Ok(p) = FindWindowW(w!("Progman"), None) {
            if let Some(x) = lookup(p) {
                return Some(x);
            }
        }
        let mut prev = None;
        while let Ok(h) = FindWindowExW(None, prev, w!("WorkerW"), None) {
            if let Some(x) = lookup(h) {
                return Some(x);
            }
            prev = Some(h)
        }
        None
    }
}
fn marker() -> PathBuf {
    util::data_dir().join("grid-owner.json")
}
fn marker_matches(saved: (isize, u32), current: (isize, u32)) -> bool {
    saved == current
}
pub fn recover() {
    let Ok(bytes) = fs::read(marker()) else { return };
    let Ok((list, pid)) = serde_json::from_slice::<(isize, u32)>(&bytes) else {
        let _ = fs::remove_file(marker());
        return;
    };
    if let Some((_, cur, owner)) = explorer() {
        if marker_matches((list, pid), (cur, owner)) {
            unsafe {
                let _ = ShowWindowAsync(hwnd(list), SW_SHOWNOACTIVATE);
            }
        }
        let _ = fs::remove_file(marker());
    }
}
fn layout() -> PathBuf {
    util::data_dir().join("../../layout.json")
}
fn folders() -> Vec<(&'static str, PathBuf)> {
    [("user", FOLDERID_Desktop), ("public", FOLDERID_PublicDesktop)].into_iter().filter_map(|(key, g)| Some((key, apps::known_dir(&g)?))).collect()
}
#[derive(Clone)]
struct Entry {
    label: String,
    path: String,
    virtual_app: bool,
}
struct Catalog {
    doc: V,
    all: HashMap<String, Entry>,
}
fn text(v: &V) -> String {
    v.as_str().unwrap_or_default().into()
}
impl Catalog {
    fn read() -> Result<Self> {
        let doc: V = serde_json::from_slice(&fs::read(layout()).map_err(|_| err("无法读取 layout.json"))?).map_err(|_| err("布局文件格式有误"))?;
        if !doc["Groups"].as_array().is_some_and(|v| v.len() == GROUP_COUNT && v.iter().all(|g| g["Name"].is_string() && g["Keys"].as_array().is_some_and(|a| a.iter().all(V::is_string)))) {
            return Err(err("分组数据不完整"));
        }
        let mut db = Self { doc, all: HashMap::new() };
        db.scan()?;
        Ok(db)
    }
    fn repair_of(&self, key: &str) -> Option<&str> {
        self.doc["Repairs"][key].as_str().map(str::trim).filter(|p| !p.is_empty() && std::path::Path::new(p).is_file())
    }
    fn scan(&mut self) -> Result<()> {
        let mut entries = HashMap::new();
        let dirs = folders();
        if dirs.len() != 2 {
            return Err(err("桌面路径未就绪"));
        }
        for (prefix, dir) in dirs {
            for f in fs::read_dir(dir).map_err(|_| err("桌面目录暂不可用"))?.flatten() {
                let Ok(m) = f.metadata() else { continue };
                if m.file_attributes() & 6 != 0 {
                    continue;
                }
                let file = f.file_name().to_string_lossy().into_owned();
                let path = f.path();
                let k = format!("{prefix}:{file}");
                let label = if !m.is_dir() && apps::starts_something(&path.to_string_lossy()) { path.file_stem().unwrap_or_default().to_string_lossy().into_owned() } else { file };
                let p = self.repair_of(&k).map(String::from).unwrap_or_else(|| path.to_string_lossy().into_owned());
                entries.insert(k, Entry { label, path: p, virtual_app: false });
            }
        }
        for (label, guid) in [("此电脑", "20D04FE0-3AEA-1069-A2D8-08002B30309D"), ("回收站", "645FF040-5081-101B-9F08-00AA002F954E"), ("控制面板", "5399E694-6CE5-4D6C-8FCE-1D8870FDCBA0")] {
            entries.insert(format!("sys:{guid}"), Entry { label: label.into(), path: format!("::{{{guid}}}"), virtual_app: false });
        }
        for p in self.doc["Added"].as_array().into_iter().flatten() {
            if let Some(k) = p["Key"].as_str() {
                let target = ["SmoothId", "Shortcut", "Target", "AppId"].into_iter().find_map(|x| p[x].as_str().filter(|s| !s.is_empty()));
                if let Some(t) = target {
                    entries.insert(format!("added:{k}"), Entry { label: text(&p["Name"]), path: t.into(), virtual_app: true });
                }
            }
        }
        // Reconcile case-only renames without forgetting entries during transient outages.
        let canonical: HashMap<_, _> = entries.keys().map(|k| (k.to_lowercase(), k.clone())).collect();
        let mut recased = false;
        for i in 0..GROUP_COUNT {
            for key in self.keys_mut(i) {
                if let Some(now) = canonical.get(&text(key).to_lowercase()) {
                    if key.as_str() != Some(now.as_str()) {
                        *key = json!(now);
                        recased = true;
                    }
                }
            }
        }
        let existing: std::collections::HashSet<_> = (0..GROUP_COUNT).flat_map(|i| self.keys(i).iter().map(|k| text(k).to_lowercase())).collect();
        let mut new: Vec<_> = entries.keys().filter(|k| !existing.contains(&k.to_lowercase())).cloned().collect();
        new.sort();
        self.all = entries;
        if recased || !new.is_empty() {
            self.keys_mut(INBOX_GROUP).extend(new.into_iter().map(V::String));
            self.save()?
        }
        Ok(())
    }
    fn save(&self) -> Result<()> {
        let bytes = serde_json::to_vec(&self.doc).map_err(|_| err("无法序列化九宫格布局"))?;
        write_atomic(&layout(), &bytes).map_err(|_| err("无法保存九宫格布局"))
    }
    fn keys(&self, n: usize) -> &[V] {
        self.doc["Groups"][n]["Keys"].as_array().map(Vec::as_slice).unwrap_or(&[])
    }
    fn keys_mut(&mut self, n: usize) -> &mut Vec<V> {
        self.doc["Groups"][n]["Keys"].as_array_mut().unwrap()
    }
    fn group(&self, n: usize) -> String {
        text(&self.doc["Groups"][n]["Name"])
    }
    fn remove_key(&mut self, key: &str) {
        for i in 0..GROUP_COUNT {
            self.keys_mut(i).retain(|v| v != key);
        }
    }
    fn move_key(&mut self, key: &str, n: usize, before: &str) {
        if key == before || n >= GROUP_COUNT {
            return;
        }
        self.remove_key(key);
        let a = self.keys_mut(n);
        let at = a.iter().position(|v| v == before).unwrap_or(a.len());
        a.insert(at, json!(key));
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Hit {
    n: usize,
    key: String,
    area: Rect,
}
#[derive(Default)]
struct Events {
    queue: Vec<(u32, i32, i32)>,
    commands: Vec<String>,
    icons: Vec<String>,
}
thread_local! {static EVENTS:RefCell<Events>=RefCell::default();}
pub fn command(s: String) {
    EVENTS.with_borrow_mut(|q| q.commands.push(s))
}
pub fn loaded(s: &str) {
    EVENTS.with_borrow_mut(|q| q.icons.push(s.into()))
}
const RESCAN: u32 = WM_APP + 82;
const CLASS: windows::core::PCWSTR = w!("CloudGrid.Desktop.4");
unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_CLOSE => {
            command(":quit".into());
            return LRESULT(0);
        }
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONUP | WM_MOUSEWHEEL | WM_DISPLAYCHANGE | WM_DPICHANGED | WM_TIMER | RESCAN | WM_CANCELMODE => {
            let (x, y) = if m == WM_TIMER {
                (w.0 as i32, 0)
            } else if m == WM_MOUSEWHEEL {
                ((w.0 >> 16) as i16 as i32, 0)
            } else {
                (l.0 as i16 as i32, (l.0 >> 16) as i16 as i32)
            };
            if m == WM_LBUTTONDOWN {
                SetCapture(h);
            }
            if m == WM_LBUTTONUP {
                let _ = ReleaseCapture();
            }
            EVENTS.with_borrow_mut(|q| {
                if m == WM_MOUSEMOVE && q.queue.last().is_some_and(|v| v.0 == m) {
                    q.queue.pop();
                }
                q.queue.push((m, x, y))
            });
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(h, m, w, l)
}
fn point() -> POINT {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    p
}
struct Window(isize);
impl Drop for Window {
    fn drop(&mut self) {
        win::destroy(self.0)
    }
}
struct Grid {
    win: Window,
    _target: DesktopWindowTarget,
    layer: Layer,
    _watch: Vec<files::Watch>,
    db: Catalog,
    monitor: util::Monitor,
    shell: (isize, isize, u32),
    hits: Vec<Hit>,
    regions: Vec<(i32, i32, i32, i32, i32)>,
    open: Option<usize>,
    page: usize,
    hover: Option<Hit>,
    press: Option<(Hit, f32, f32)>,
    drag: bool,
    dirty: bool,
    delayed: Option<Instant>,
    icons: u16,
    attached: bool,
    tip: bool,
    down: bool,
}
impl Drop for Grid {
    fn drop(&mut self) {
        if self.attached {
            recover()
        }
    }
}
impl Grid {
    fn create(app: &App) -> Result<Self> {
        unsafe {
            let shell = explorer().ok_or_else(|| err("正在等待资源管理器"))?;
            let db = Catalog::read()?;
            let m = primary()?;
            let hi = GetModuleHandleW(None)?;
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: CLASS, hInstance: hi.into(), hCursor: LoadCursorW(None, IDC_HAND)?, ..Default::default() });
            let h = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP, CLASS, w!("云格桌面"), WS_POPUP, m.x, m.y, 1, 1, None, None, Some(hi.into()), None)?;
            let window = Window(id(h));
            let target = app.gfx.compositor.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(h, false)?;
            let layer = app.gfx.layer()?;
            target.SetRoot(&layer.visual)?;
            let to = id(h);
            let watch = folders()
                .into_iter()
                .filter_map(|(_, d)| {
                    files::watch(&d, move || {
                        let _ = PostMessageW(Some(hwnd(to)), RESCAN, WPARAM(0), LPARAM(0));
                    })
                })
                .collect();
            SetTimer(Some(h), 2, 1000, None);
            let mut g = Self {
                win: window,
                _target: target,
                layer,
                _watch: watch,
                db,
                monitor: m,
                shell,
                hits: vec![],
                regions: vec![],
                open: None,
                page: 0,
                hover: None,
                press: None,
                drag: false,
                dirty: true,
                delayed: None,
                icons: 100,
                attached: false,
                tip: false,
                down: false,
            };
            g.paint(app)?;
            g.align()?;
            if !app.run.trial && !app.run.hands_off {
                if !IsWindowVisible(h).as_bool() {
                    return Err(err("云格窗口未能显示"));
                }
                g.attach(app)?;
                if !g.attached {
                    SetTimer(Some(h), ATTACH_TIMER, 50, None);
                }
            }
            Ok(g)
        }
    }
    fn attach(&mut self, app: &App) -> Result<()> {
        if self.attached || app.run.trial || app.run.hands_off || !guarded() {
            return Ok(());
        }
        unsafe {
            let h = hwnd(self.win.0);
            if !IsWindowVisible(h).as_bool() {
                return Ok(());
            }
            if IsWindowVisible(hwnd(self.shell.1)).as_bool() {
                let bytes = serde_json::to_vec(&(self.shell.1, self.shell.2)).map_err(|_| err("无法记录桌面状态"))?;
                write_atomic(&marker(), &bytes).map_err(|_| err("无法记录桌面状态"))?;
                self.attached = true;
                ShowWindowAsync(hwnd(self.shell.1), SW_HIDE).ok()?;
            } else {
                // Already hidden by Explorer or user; don't keep polling the attach timer.
                self.attached = true;
            }
            let _ = KillTimer(Some(h), ATTACH_TIMER);
        }
        Ok(())
    }
    fn align(&self) -> Result<()> {
        unsafe {
            let h = hwnd(self.win.0);
            let host = hwnd(self.shell.0);
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            }
            if GetWindow(host, GW_HWNDPREV).ok() != Some(h) {
                let prev = GetWindow(host, GW_HWNDPREV).unwrap_or(HWND_BOTTOM);
                SetWindowPos(h, Some(prev), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW | SWP_NOOWNERZORDER)?;
            }
            if !IsWindowVisible(h).as_bool() {
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            }
            Ok(())
        }
    }
    fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits.iter().rev().find(|v| v.area.contains(x, y)).cloned()
    }
    fn expand(&mut self, n: Option<usize>) {
        self.open = n;
        self.page = 0;
        self.hover = None;
        self.tip = false;
        self.dirty = true;
        self.down = false;
        unsafe {
            SetTimer(Some(hwnd(self.win.0)), 2, if n.is_some() { 65 } else { 1000 }, None);
        }
    }

    fn paint(&mut self, app: &App) -> Result<()> {
        let st = &app.st;
        let m = &self.monitor;
        let k = m.scale;
        let (sw, sh) = (m.w as f32 / k, m.h as f32 / k);
        let r = (sh / 900.).min(sw / 850.).min(1.);
        let gap = 18. * r;
        let cap = (sh - 30. * r) / 4. - 36. * r;
        let card = ((cap * 0.955).min(232.) * self.db.doc["Size"].as_f64().unwrap_or(100.).clamp(75., 105.) as f32 / 100.).min(cap).floor();
        let step = card + 36. * r;
        let top = (28. * r).min((sh - 4. * step) / 2. + 3. * r);
        let left = 24. * r;
        let side = left + card * 2. + gap;
        let pw = (sw - side - 32.).min(416. * r).max(160.).min(sw - 24.);
        let width = if self.open.is_some() { (side + pw + 32.).min(sw) } else { (side + if self.tip { 290. } else { 95. }).min(sw) };
        // Warm visible icons first in deterministic order, then the rest.
        for n in 0..8 {
            for key in visible(&self.db, n).into_iter().take(9) {
                if let Some(entry) = self.db.all.get(key) {
                    let _ = st.app_icon(&entry.path);
                }
            }
        }
        if let Some(n) = self.open {
            for key in visible(&self.db, n) {
                if let Some(entry) = self.db.all.get(key) {
                    let _ = st.app_icon(&entry.path);
                }
            }
        }
        let mut hits = vec![];
        let mut regions = vec![];
        let mut region = |a: Rect, q: f32| {
            let a = a.scale(k);
            regions.push((a.x.floor() as i32, a.y.floor() as i32, a.right().ceil() as i32, a.bottom().ceil() as i32, (q * k) as i32));
        };
        let zoom = st.cfg.general.grid_icons.clamp(70, 125) as f32 / 100.;
        self.icons = st.cfg.general.grid_icons;
        let wall = app.walls.get(&m.id);
        let db = &self.db;
        let hover = &self.hover;
        self.layer.paint(width, sh, k, |p| {
            for n in 0..8 {
                let a = rect(left + (n % 2) as f32 * (card + gap), top + (n / 2) as f32 * step, card, card);
                let label = rect(a.x, a.bottom(), card, 31. * r);
                let g = &db.doc["Groups"][n];
                let alpha = (g["Opacity"].as_f64().unwrap_or(70.) as f32 / 100.).clamp(0.25, 1.);
                let tone = g["Tone"].as_u64().unwrap_or(0) as usize;
                let hue = rgb([0x7061ac, 0x3a74bc, 0x257d89, 0xac6342, 0x328777, 0xaa4b67, 0x547bb1, 0x646b8b][n]);
                let hue = [hue, rgb(0x497ad4), rgb(0x8c6ad4), rgb(0x379b85), rgb(0xbb7541), rgb(0x5a606e)].get(tone).copied().unwrap_or(hue);
                let q = card * 0.155;
                region(a.inset(-7., -7.), q + 6.);
                region(label, 5.);
                for i in 1..=5 {
                    let b = i as f32;
                    p.fill(a.inset(-b, -b).offset(0., 2.), q + b, Color::BLACK.alpha(0.042));
                }
                p.fill(a, q, rgb(0x121828).alpha(alpha * 0.74));
                if let Some(b) = wall {
                    p.image_region(b, a, rect(0., 0., sw, sh), q, alpha * 0.83)
                }
                p.fill_gradient(a, q, &[(0., hue.alpha(alpha * 0.52)), (0.53, hue.mix(rgb(0x242838), 0.76).alpha(alpha * 0.65)), (1., rgb(0x1e2437).alpha(alpha * 0.7))], false);
                p.stroke(a.inset(0.5, 0.5), q, 1., Color::WHITE.alpha(if self.drag && hover.as_ref().is_some_and(|v| v.n == n) { 0.9 } else { 0.23 }));
                title(p, &db.group(n), label, 13.5 * r);
                hits.push(Hit { n, key: String::new(), area: rect(a.x, a.y, a.w, a.h + label.h) });
                let keys = visible(db, n);
                let cell = card * 0.892 / 3.;
                for (i, key) in keys.iter().take(9).enumerate() {
                    let t = rect(a.x + card * 0.054 + (i % 3) as f32 * cell, a.y + card * 0.054 + (i / 3) as f32 * cell, cell, cell);
                    if i == 8 && keys.len() > 9 {
                        p.fill(t.inset(cell * 0.14, cell * 0.14), card * 0.068, Color::WHITE.alpha(0.18));
                        title(p, &format!("+{}", keys.len() - 8), t, card * 0.093);
                        break;
                    }
                    tile(p, st, db, &mut hits, hover, n, key, t, card * 0.214 * zoom, false);
                }
            }
            let count = visible(db, INBOX_GROUP).len();
            if count > 0 {
                let a = rect(side + 11., top, 76., 32.);
                p.fill(a, 16., rgb(0x333e59).alpha(0.95));
                title(p, &format!("待整理 {count}"), a, 12.);
                region(a, 16.);
                hits.push(Hit { n: INBOX_GROUP, key: String::new(), area: a });
            }

            if let Some(n) = self.open {
                let items = visible(db, n);
                let rows = ((sh - 148.) / 92.).floor().max(1.) as usize;
                let max = rows * 4;
                let pages = items.len().div_ceil(max).max(1);
                let page = self.page.min(pages - 1);
                let h = 82. + items.len().min(max).div_ceil(4).max(1) as f32 * 92.;
                let a = rect((side + 18.).min(sw - pw - 12.), (sh - h) * 0.5, pw, h);
                region(a, 23.);
                p.fill_gradient(a, 23., &[(0., rgb(0x353e56).alpha(0.98)), (1., rgb(0x181f31).alpha(0.97))], false);
                p.stroke(a.inset(0.6, 0.6), 23., 1., Color::WHITE.alpha(0.26));
                let name = if pages > 1 { format!("{}    {}/{} · 滚轮翻页", db.group(n), page + 1, pages) } else { format!("{}   ·   {}", db.group(n), items.len()) };
                title(p, &name, rect(a.x, a.y + 8., pw, 40.), 16.);
                hits.push(Hit { n, key: PANEL_BG.into(), area: a });
                let cell = (pw - 20.) / 4.;
                for (i, key) in items.iter().skip(max * page).take(max).enumerate() {
                    let t = rect(a.x + 10. + (i % 4) as f32 * cell, a.y + 55. + (i / 4) as f32 * 92., cell, 88.);
                    tile(p, st, db, &mut hits, hover, n, key, t, (43. * zoom).min(cell * 0.72), true);
                }
                if items.is_empty() {
                    title(p, "暂无应用", a, 14.);
                }
            }
            if self.tip && !self.drag {
                if let Some(v) = hover {
                    if let Some(e) = db.all.get(&v.key) {
                        let tw = (p.measure(&e.label, 12., 500) + 24.).min(300.);
                        let a = rect((v.area.cx() - tw / 2.).clamp(4., (width - tw - 4.).max(4.)), if v.area.y < 36. { v.area.bottom() } else { v.area.y - 32. }, tw, 29.);
                        region(a, 9.);
                        p.fill(a, 9., rgb(0x101624).alpha(0.96));
                        title(p, &e.label, a.inset(6., 0.), 12.);
                    }
                }
            }
        })?;
        if self.regions != regions {
            win::place(self.win.0, m.x, m.y, (width * k).ceil() as i32, m.h);
            win::region(self.win.0, (0, 0), &regions);
            self.regions = regions;
        }
        // Aggregate window properties let the deployment probe check the live interface.
        unsafe {
            let h = hwnd(self.win.0);
            let cache = st.icons.borrow();
            let loaded = db.all.values().filter(|e| cache.get(&e.path).is_some_and(Option::is_some)).count();
            let login = match AUTOSTART_CACHE.load(std::sync::atomic::Ordering::Relaxed) {
                0 => 0,
                1 => 1,
                _ => st.autostart as usize,
            };
            for (key, value) in [
                (w!("CloudGrid.Items"), db.all.len()),
                (w!("CloudGrid.Loaded"), loaded),
                (w!("CloudGrid.Open"), self.open.map_or(0, |i| i + 1)),
                (w!("CloudGrid.Pins"), st.pins().len()),
                (w!("CloudGrid.Login"), login),
            ] {
                if value > 0 {
                    let _ = SetPropW(h, key, Some(HANDLE(value as _)));
                } else {
                    let _ = RemovePropW(h, key);
                }
            }
        }
        self.hits = hits;
        self.dirty = false;
        Ok(())
    }
}
fn primary() -> Result<util::Monitor> {
    util::monitors().into_iter().find(|m| m.primary).ok_or_else(|| err("未找到主屏幕"))
}
fn visible(db: &Catalog, n: usize) -> Vec<&str> {
    db.keys(n).iter().filter_map(V::as_str).filter(|k| db.all.contains_key(*k)).collect()
}
fn title(p: &Painter, s: &str, a: Rect, size: f32) {
    let t = TextStyle { size, align: Align::Center, weight: 550, wrap: false, color: Color::WHITE };
    p.text(s, a.offset(0., 1.), TextStyle { color: Color::BLACK.alpha(0.83), ..t });
    p.text(s, a, t);
}
fn tile(p: &Painter, st: &State, db: &Catalog, hits: &mut Vec<Hit>, hover: &Option<Hit>, n: usize, key: &str, a: Rect, size: f32, large: bool) {
    let Some(e) = db.all.get(key) else { return };
    let hit = Hit { key: key.into(), area: a, n };
    let hot = hover.as_ref() == Some(&hit);
    hits.push(hit);
    let d = if hot { size * 1.095 } else { size };
    if hot {
        p.fill(a.inset(1., 1.), 12., Color::WHITE.alpha(0.13))
    }
    let box_ = rect(a.cx() - d / 2., a.cy() - d / 2. - if large { 10. } else { 0. }, d, d);
    if let Some(b) = st.app_icon(&e.path) {
        p.image_fit(&b, box_, 1.)
    } else {
        p.fill(box_, d * 0.24, rgb(0x526888));
        title(p, &e.label.chars().take(1).collect::<String>(), box_, d * 0.46)
    }
    if large {
        title(p, &e.label, rect(a.x + 3., a.bottom() - 23., a.w - 6., 20.), 12.)
    }
}

fn pick_menu(owner: isize, items: &[(usize, String)]) -> usize {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return 0 };
        for (i, name) in items {
            let _ = AppendMenuW(menu, if *i == 0 { MF_SEPARATOR } else { MF_STRING }, *i, &HSTRING::from(name.replace('&', "&&")));
        }
        let pt = point();
        let h = hwnd(owner);
        let _ = SetForegroundWindow(h);
        let i = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, pt.x, pt.y, None, h, None).0;
        let _ = DestroyMenu(menu);
        let _ = PostMessageW(Some(h), WM_NULL, WPARAM(0), LPARAM(0));
        i as usize
    }
}
fn ask_name(old: &str) -> Option<String> {
    unsafe {
        let pt = point();
        let mon = primary().ok()?;
        let width = (280. * mon.scale) as i32;
        let edit = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_CLIENTEDGE,
            w!("EDIT"),
            &HSTRING::from(old),
            WS_POPUP | WS_BORDER | WINDOW_STYLE(0x80),
            pt.x.clamp(mon.x, mon.x + mon.w - width),
            pt.y.min(mon.y + mon.h - 52),
            width,
            42,
            None,
            None,
            Some(GetModuleHandleW(None).ok()?.into()),
            None,
        )
        .ok()?;
        let _owned = Window(id(edit));
        let _ = ShowWindow(edit, SW_SHOW);
        let _ = SetForegroundWindow(edit);
        let _ = SetFocus(Some(edit));
        SendMessageW(edit, EM_SETLIMITTEXT, Some(WPARAM(NAME_LIMIT)), Some(LPARAM(0)));
        SendMessageW(edit, 0xb1, Some(WPARAM(0)), Some(LPARAM(-1)));
        let mut msg = MSG::default();
        while GetFocus() == edit {
            if GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
                PostQuitMessage(0);
                break;
            }
            if msg.message == WM_KEYDOWN {
                if msg.wParam.0 == 27 {
                    break;
                }
                if msg.wParam.0 == 13 {
                    let mut buf = [0; 65];
                    let n = GetWindowTextW(edit, &mut buf);
                    let s = String::from_utf16_lossy(&buf[..n as usize]).trim().chars().take(NAME_LIMIT).collect::<String>();
                    return (!s.is_empty()).then_some(s);
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        None
    }
}
fn choose_exe(owner: isize) -> Option<String> {
    unsafe {
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let _ = dlg.SetTitle(w!("重新定位程序 · 选择 EXE 或快捷方式"));
        let _ = dlg.SetFileTypes(&[windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC { pszName: w!("程序或快捷方式"), pszSpec: w!("*.exe;*.lnk") }]);
        dlg.Show(Some(hwnd(owner))).ok()?;
        let file = dlg.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = file.to_string().ok();
        CoTaskMemFree(Some(file.0 as _));
        s.filter(|v| matches!(std::path::Path::new(v).extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(), Some("exe" | "lnk")))
    }
}
fn identity(st: &State, e: &Entry) -> String {
    if e.virtual_app {
        return e.path.clone();
    }
    let link = apps::shortcut(&e.path);
    if link.program.is_empty() && e.path.to_lowercase().ends_with(".lnk") {
        return e.path.clone();
    }
    if let Some(a) = st.apps.iter().find(|a| a.id.eq_ignore_ascii_case(&link.id) || (!a.shared && !link.program.is_empty() && a.target.eq_ignore_ascii_case(&link.program))) {
        return a.id.clone();
    }
    if link.id.starts_with("steam:") {
        return link.id;
    }
    e.path.clone()
}
impl Grid {
    fn groups(&self, owner: isize) -> Option<usize> {
        pick_menu(owner, &(0..9).map(|n| (n + 1, self.db.group(n))).collect::<Vec<_>>()).checked_sub(1)
    }
    fn add_app(&mut self, app: &mut App, uid: &str) -> Result<()> {
        let Some(n) = self.groups(app.link_host()) else { return Ok(()) };
        let existing = self
            .db
            .all
            .iter()
            .find(|(_, e)| e.path.eq_ignore_ascii_case(uid) || e.virtual_app && e.path == uid)
            .map(|(k, _)| k.clone())
            .or_else(|| self.db.all.iter().find(|(_, e)| !e.virtual_app && apps::starts_something(&e.path) && identity(&app.st, e).eq_ignore_ascii_case(uid)).map(|(k, _)| k.clone()));
        let key = if let Some(k) = existing {
            k
        } else {
            let key = format!("smooth:{uid}");
            let name = app.st.app_name(uid);
            if !self.db.doc["Added"].is_array() {
                self.db.doc["Added"] = json!([])
            }
            self.db.doc["Added"].as_array_mut().unwrap().push(json!({"Name":name,"Key":key,"SmoothId":uid,"Target":uid}));
            let k = format!("added:{key}");
            self.db.all.insert(k.clone(), Entry { label: name, path: uid.into(), virtual_app: true });
            k
        };
        self.db.move_key(&key, n, "");
        self.db.save()?;
        self.dirty = true;
        app.say("已添加到九宫格", &self.db.group(n));
        Ok(())
    }
    fn appearance(&mut self, owner: isize, what: &str, n: Option<usize>) -> Result<()> {
        let items: Vec<(usize, String)> = match what {
            ":size" => [75, 85, 95, 100, 105].into_iter().map(|x| (x, format!("{x}%"))).collect(),
            ":alpha" => [35, 50, 70, 85, 100].into_iter().map(|x| (x, format!("不透明度 {x}%"))).collect(),
            _ => ["自动配色", "雾蓝", "薰衣草", "青竹", "琥珀", "石墨"].into_iter().enumerate().map(|(i, v)| (i + 1, v.into())).collect(),
        };
        let v = pick_menu(owner, &items);
        if v == 0 {
            return Ok(());
        }
        match what {
            ":size" => self.db.doc["Size"] = json!(v),
            ":alpha" => {
                for i in 0..8 {
                    if n.is_none() || n == Some(i) {
                        self.db.doc["Groups"][i]["Opacity"] = json!(v)
                    }
                }
            }
            _ => {
                if let Some(i) = n {
                    self.db.doc["Groups"][i]["Tone"] = json!(v - 1)
                }
            }
        }
        self.dirty = true;
        self.db.save()
    }

    fn menu(&mut self, app: &mut App, hit: Hit) -> Result<()> {
        let n = hit.n;
        let key = hit.key;
        let h = self.win.0;
        let mut list = vec![];
        let uid = self.db.all.get(&key).map(|e| identity(&app.st, e)).unwrap_or_default();
        let pinned = !uid.is_empty() && app.st.pins().iter().any(|p| p.eq_ignore_ascii_case(&uid));
        if let Some(e) = if key == PANEL_BG { None } else { self.db.all.get(&key) } {
            if e.virtual_app || apps::starts_something(&e.path) {
                list.push((1, if pinned { "从 Dock 取消固定" } else { "固定到 Dock" }.into()));
            }
            list.extend([(2, "移至分组…".into()), (3, "移到本组首位".into())]);
            if e.virtual_app {
                list.push((4, "从九宫格移除".into()))
            } else if !key.starts_with("sys:") {
                list.push((5, "重新定位程序…".into()))
            }
            list.push((0, String::new()));
        }
        list.extend([
            (10, format!("展开「{}」", self.db.group(n))),
            (11, "重命名…".into()),
            (12, "卡片配色…".into()),
            (13, "背景透明度…".into()),
            (14, "卡片尺寸…".into()),
            (0, String::new()),
            (15, "待整理".into()),
            (16, "云格设置".into()),
            (17, "退出并恢复 Windows".into()),
        ]);
        self.tip = false;
        self.hover = None;
        self.dirty = true;
        match pick_menu(h, &list) {
            1 => {
                let mut pins = app.st.pins().to_vec();
                if pinned {
                    pins.retain(|k| !k.eq_ignore_ascii_case(&uid))
                } else {
                    pins.push(uid.clone())
                }
                app.set(|c| {
                    c.bar.pins = Some(pins);
                    c.bar.hidden_apps.retain(|v| !v.eq_ignore_ascii_case(&uid));
                });
            }
            2 => {
                if let Some(g) = self.groups(h) {
                    self.db.move_key(&key, g, "");
                    self.expand(None);
                    self.db.save()?
                }
            }
            3 => {
                let first = self.db.keys(n).first().map(text).unwrap_or_default();
                self.db.move_key(&key, n, &first);
                self.db.save()?
            }
            4 => {
                self.db.remove_key(&key);
                if let Some(a) = self.db.doc["Added"].as_array_mut() {
                    a.retain(|v| format!("added:{}", text(&v["Key"])) != key)
                }
                self.db.all.remove(&key);
                self.db.save()?
            }
            5 => {
                if let Some(path) = choose_exe(h) {
                    self.db.doc["Repairs"][&key] = json!(path);
                    self.db.save()?;
                    self.db.scan()?
                }
            }
            10 => self.expand(Some(n)),
            11 => {
                if let Some(name) = ask_name(&self.db.group(n)) {
                    self.db.doc["Groups"][n]["Name"] = json!(name);
                    self.db.save()?
                }
            }
            12 => self.appearance(h, ":tone", Some(n))?,
            13 => self.appearance(h, ":alpha", Some(n))?,
            14 => self.appearance(h, ":size", None)?,
            15 => self.expand(Some(INBOX_GROUP)),
            16 => {
                self.expand(None);
                app.open(What::Settings(Page::Desktop), None, None)
            }
            17 => app.quit(),
            _ => {}
        }
        self.align()?;
        Ok(())
    }
    fn click(&mut self, app: &mut App, hit: Hit) {
        if hit.key == PANEL_BG {
            return;
        }
        if hit.key.is_empty() {
            self.expand(if self.open == Some(hit.n) { None } else { Some(hit.n) });
            return;
        }
        if let Some(e) = self.db.all.get(&hit.key).cloned() {
            self.expand(None);
            if e.virtual_app {
                app.launch(e.path, false)
            } else {
                let path = if e.path.starts_with("::") { format!("shell:{}", e.path) } else { e.path };
                app.expect();
                let tools = app.st.cfg.tools.clone();
                util::thread("desktop-open", move || crate::acts::launch(&tools, &path));
            }
        }
    }
    fn route(&mut self, app: &mut App, m: u32, x: i32, y: i32) -> Result<()> {
        let h = hwnd(self.win.0);
        let k = self.monitor.scale;
        let (px, py) = (x as f32 / k, y as f32 / k);
        let hit = self.hit(px, py);
        match m {
            WM_MOUSEMOVE => {
                if let Some((a, u, v)) = &self.press {
                    if !a.key.is_empty() && a.key != PANEL_BG && ((px - u).abs() + (py - v).abs()) > 6. {
                        self.drag = true;
                    }
                }
                if self.hover != hit {
                    self.hover = hit;
                    self.dirty = true;
                    self.tip = false;
                    unsafe {
                        SetTimer(Some(h), 3, 390, None);
                    }
                }
            }
            WM_LBUTTONDOWN => {
                self.drag = false;
                self.press = hit.map(|a| (a, px, py));
            }
            WM_LBUTTONUP => {
                if let Some((a, _, _)) = self.press.take() {
                    if let Some(b) = hit {
                        if self.drag {
                            let before = if b.key == PANEL_BG { "" } else { b.key.as_str() };
                            self.db.move_key(&a.key, b.n, before);
                            self.db.save()?;
                            self.expand(None)
                        } else if a == b {
                            self.click(app, b)
                        }
                    }
                }
                self.drag = false;
                self.dirty = true;
            }
            WM_CANCELMODE => {
                self.drag = false;
                self.press = None
            }
            WM_RBUTTONUP => {
                if let Some(a) = hit {
                    self.menu(app, a)?
                }
            }
            WM_MOUSEWHEEL => {
                if let Some(n) = self.open {
                    let rows = ((self.monitor.h as f32 / k - 148.) / 92.).floor().max(1.) as usize;
                    let max = visible(&self.db, n).len().saturating_sub(1) / (rows * 4);
                    self.page = if x > 0 { self.page.saturating_sub(1) } else { (self.page + 1).min(max) };
                    self.dirty = true
                }
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED => {
                self.monitor = primary()?;
                self.regions.clear();
                self.expand(None)
            }
            RESCAN => {
                self.delayed = Some(Instant::now() + Duration::from_millis(300));
                unsafe {
                    SetTimer(Some(h), 4, 330, None);
                }
            }

            WM_TIMER => unsafe {
                if x == ATTACH_TIMER as i32 {
                    self.attach(app)?;
                    return Ok(());
                }
                if x == 3 || x == 4 {
                    let _ = KillTimer(Some(h), x as usize);
                }
                if x == 2 || x == 3 {
                    let p = point();
                    let here = WindowFromPoint(p) == h;
                    if !here && self.hover.take().is_some() {
                        self.dirty = true;
                        self.tip = false;
                    }
                    if here && x == 3 && self.hover.is_some() {
                        self.tip = true;
                        self.dirty = true;
                    }
                    if self.open.is_some() {
                        let down = GetAsyncKeyState(1) < 0 || GetAsyncKeyState(2) < 0;
                        if GetAsyncKeyState(27) < 0 || (down && !self.down && !here && self.press.is_none()) {
                            self.expand(None)
                        }
                        self.down = down;
                    }
                    if self.press.is_some() && GetAsyncKeyState(1) >= 0 && GetCapture() != h {
                        self.press = None;
                        self.drag = false;
                    }
                    if x == 2 && self.open.is_none() {
                        self.align()?;
                    }
                }
            },
            _ => {}
        }
        Ok(())
    }
}
fn needs_icon_repaint(db: &Catalog, custom: &std::collections::BTreeMap<String, String>, loaded: &[String]) -> bool {
    !loaded.is_empty()
        && loaded.iter().any(|k| {
            db.all.values().any(|e| e.path == *k || custom.get(&e.path).is_some_and(|p| p == k))
        })
}
pub struct Engine {
    grid: Option<Grid>,
    next: Instant,
    warning: String,
    last: Instant,
    enabled: bool,
    hotkey_host: Option<isize>,
}
impl Drop for Engine {
    fn drop(&mut self) {
        if let Some(host) = self.hotkey_host.take() {
            unsafe {
                let _ = UnregisterHotKey(Some(hwnd(host)), HOTKEY_ID);
            }
        }
    }
}
impl Engine {
    pub fn new(app: &App) -> Self {
        let now = Instant::now();
        let hotkey_host = if !app.run.trial && !app.run.hands_off {
            let host = app.link_host();
            let ok = unsafe { RegisterHotKey(Some(hwnd(host)), HOTKEY_ID, MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, 0x52).is_ok() };
            if !ok {
                command(":hotkey".into());
            }
            // Refresh autostart status off the UI thread so startup never blocks on schtasks.exe.
            util::thread("autostart-check", || {
                AUTOSTART_CACHE.store(crate::install::autostart() as u8, std::sync::atomic::Ordering::Relaxed);
                command(":paint".into());
            });
            ok.then_some(host)
        } else {
            None
        };
        Self { grid: None, next: now, warning: String::new(), last: now, enabled: false, hotkey_host }
    }
    pub fn step(&mut self, app: &mut App) {
        let mut events = EVENTS.with_borrow_mut(std::mem::take);
        let now = Instant::now();
        let on = app.st.cfg.general.grid && !app.run.trial && !app.run.hands_off;
        if events.commands.iter().any(|s| s == ":quit") {
            app.quit();
            return;
        }
        if events.commands.iter().any(|s| s == ":hotkey") {
            app.say("紧急快捷键被占用", "请使用设置中的退出按钮恢复 Windows");
        }
        if self.enabled != on {
            self.enabled = on;
            self.grid = None;
            self.next = now;
            self.warning.clear();
            if on {
                app.wallpaper()
            }
        }
        if !on {
            if events.commands.iter().any(|s| s != ":paint" && s != ":hotkey") {
                app.say("请先开启九宫格", "在云格设置的桌面九宫格页面开启");
            }
            return;
        }
        if now >= self.last {
            self.last = now + Duration::from_millis(900);
            if self.grid.as_ref().is_some_and(|g| (g.attached && !guarded()) || explorer() != Some(g.shell) || unsafe { !IsWindow(Some(hwnd(g.win.0))).as_bool() }) {
                self.grid = None;
                self.next = now + Duration::from_millis(600);
            }
        }
        if self.grid.is_none() && now >= self.next {
            match Grid::create(app) {
                Ok(g) => {
                    self.grid = Some(g);
                    self.warning.clear()
                }
                Err(e) => {
                    let message = e.message();
                    if message != self.warning {
                        app.say("九宫格未加载，保留系统桌面", &message)
                    }
                    self.warning = message;
                    self.next = now + Duration::from_millis(1500);
                }
            }
        }
        let Some(g) = self.grid.as_mut() else { return };
        if g.icons != app.st.cfg.general.grid_icons || g.layer.stale() || needs_icon_repaint(&g.db, &app.st.cfg.bar.icons, &events.icons) {
            g.dirty = true;
        }
        for s in events.commands.drain(..) {
            let owner = app.link_host();
            let result = match s.as_str() {
                ":paint" => {
                    g.dirty = true;
                    Ok(())
                }
                ":hotkey" => Ok(()),
                ":refresh" => {
                    g.delayed = Some(now);
                    for e in g.db.all.values() {
                        app.st.icons.borrow_mut().remove(&e.path);
                    }
                    Ok(())
                }
                ":alpha" | ":size" => g.appearance(owner, &s, None),
                _ => g.add_app(app, &s),
            };
            if let Err(e) = result {
                app.say("云格桌面", &e.message())
            }
        }
        for (m, x, y) in events.queue {
            if let Err(e) = g.route(app, m, x, y) {
                app.say("云格桌面", &e.message());
            }
        }
        if g.delayed.is_some_and(|t| now >= t) {
            g.delayed = None;
            if let Err(e) = g.db.scan() {
                app.say("刷新失败", &e.message())
            }
            g.dirty = true;
        }
        if g.dirty {
            if let Err(e) = g.paint(app) {
                self.grid = None;
                self.next = now + Duration::from_secs(3);
                app.say("九宫格绘制失败，已恢复桌面", &e.message());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cross_group_move_and_reorder_preserve_unknown_fields() {
        let groups: Vec<_> = (0..GROUP_COUNT).map(|i| json!({"Name":format!("组 {i}"),"Keys":[],"Tone":2,"Opacity":70})).collect();
        let mut db = Catalog { doc: json!({"Groups":groups,"Dock":{"Pins":["profile"]},"Extra":true}), all: HashMap::new() };
        db.doc["Groups"][0]["Keys"] = json!(["user:浏览器.lnk", "public:浏览器.lnk", "user:甲"]);
        db.doc["Groups"][INBOX_GROUP]["Keys"] = json!(["user:乙"]);
        db.move_key("user:乙", 0, "public:浏览器.lnk");
        db.move_key("user:甲", 0, "user:乙");
        db.move_key("user:甲", 0, "user:甲");
        assert_eq!(db.doc["Groups"][0]["Keys"], json!(["user:浏览器.lnk", "user:甲", "user:乙", "public:浏览器.lnk"]));
        assert!(db.keys(INBOX_GROUP).is_empty());
        db.move_key("user:甲", 1, "");
        assert_eq!(db.keys(1), &[json!("user:甲")]);
        db.remove_key("user:甲");
        assert!(db.keys(1).is_empty());
        assert_eq!(db.doc["Dock"]["Pins"], json!(["profile"]));
        assert_eq!(db.doc["Extra"], true);
    }
    #[test]
    fn disconnected_entries_keep_slots_without_empty_tiles() {
        let mut db = Catalog { doc: json!({"Groups":[{"Keys":["gone","next"]}]}), all: HashMap::new() };
        let e = Entry { label: "app".into(), path: "app.exe".into(), virtual_app: false };
        db.all.insert("next".into(), e.clone());
        assert_eq!(visible(&db, 0), ["next"]);
        db.all.insert("gone".into(), e);
        assert_eq!(visible(&db, 0), ["gone", "next"]);
    }
    #[test]
    fn icon_repaint_ignores_unrelated_events_even_with_virtual_apps() {
        let mut db = Catalog { doc: json!({}), all: HashMap::new() };
        db.all.insert("added:v".into(), Entry { label: "v".into(), path: "app.id".into(), virtual_app: true });
        let mut custom = std::collections::BTreeMap::new();
        custom.insert("app.id".into(), "custom.png".into());
        assert!(!needs_icon_repaint(&db, &custom, &["tray:unrelated".into()]));
        assert!(needs_icon_repaint(&db, &custom, &["app.id".into()]));
        assert!(needs_icon_repaint(&db, &custom, &["custom.png".into()]));
    }
    #[test]
    fn empty_repairs_and_stale_markers_are_handled_safely() {
        let db = Catalog { doc: json!({"Repairs":{"user:empty.lnk":""}}), all: HashMap::new() };
        assert_eq!(db.repair_of("user:empty.lnk"), None);
        assert!(marker_matches((10, 20), (10, 20)));
        assert!(!marker_matches((10, 20), (11, 20)));
    }
}
