//! Clipboard history belongs to the user process. The GNOME adapter only
//! transfers selected formats and removes transient images after delivery.
use super::*;
use crate::views::clips::{COLS, PAGE};
use smooth_compose::{Align, Painter, TextStyle};
use smooth_core::{
    i18n::tr,
    stash::{Picture, Sort, StashKind},
    store,
};
use smooth_platform::image::{self, Pixels};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::Path,
};

const MAX_IMAGE: u64 = 32 * 1024 * 1024;
fn stash() -> PathBuf {
    util::data_dir().join("stash")
}

fn private(dir: &Path) -> io::Result<()> {
    fs::DirBuilder::new().mode(0o700).recursive(true).create(dir)?;
    let m = dir.symlink_metadata()?;
    if !m.is_dir() {
        return Err(io::Error::other("invalid stash directory"));
    }
    if m.permissions().mode() & 0o077 != 0 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

// Never remove or relay an arbitrary path supplied by the socket or stash file.
fn managed(path: &Path, dir: &Path) -> bool {
    path.parent() == Some(dir) && path.extension().is_some_and(|e| e == "png") && path.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}
fn transfer(path: &Path, dir: &Path) -> bool {
    path.parent() == Some(dir)
        && path.extension().is_some_and(|e| e == "png")
        && path.file_stem().and_then(|s| s.to_str()).and_then(|s| s.strip_prefix("clipboard-")).is_some_and(|s| s.len() == 36 && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
}
fn checked_png(path: &Path) -> io::Result<Vec<u8>> {
    let meta = path.symlink_metadata()?;
    if !meta.is_file() || meta.len() > MAX_IMAGE {
        return Err(io::Error::other("unsupported clipboard image"));
    }
    let data = fs::read(path)?;
    if !data.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") || data.len() < 33 {
        return Err(io::Error::other("clipboard image is not a PNG"));
    }
    Ok(data)
}
fn keep_image(src: &Path, dir: &Path, shot: bool) -> io::Result<(StashKind, Picture)> {
    let data = checked_png(src)?;
    let w = u32::from_be_bytes(data[16..20].try_into().unwrap());
    let h = u32::from_be_bytes(data[20..24].try_into().unwrap());
    if w == 0 || h == 0 || w > 16384 || h > 16384 || u64::from(w) * u64::from(h) > 32 * 1024 * 1024 {
        return Err(io::Error::other("unsupported clipboard image dimensions"));
    }
    // Decode a thumbnail first so malformed images cannot evict valid history.
    image::decode(&data, 64)?;
    let digest = glib::compute_checksum_for_data(glib::ChecksumType::Sha256, &data).ok_or_else(|| io::Error::other("cannot identify clipboard image"))?;
    private(dir)?;
    let dest = dir.join(format!("{digest}.png"));
    if !dest.is_file() {
        store::write_atomic(&dest, &data)?;
    }
    Ok((StashKind::Image(dest.to_string_lossy().into_owned()), Picture { w, h, bytes: data.len() as u64, shot }))
}

fn incoming(v: &Value) -> Option<StashKind> {
    if let Some(text) = v["text"].as_str().filter(|s| !s.is_empty() && s.len() <= 1024 * 1024 && !s.contains('\0')) {
        return Some(StashKind::Text(text.into()));
    }
    let paths = v["files"].as_array()?;
    if paths.is_empty() || paths.len() > 4096 {
        return None;
    }
    let files = paths.iter().map(|p| p.as_str().filter(|s| s.starts_with('/') && !s.contains('\0')).map(str::to_owned)).collect::<Option<Vec<String>>>()?;
    Some(StashKind::Files(files))
}

impl Shell {
    pub(super) fn load_stash(&mut self) {
        if self.testing {
            return;
        }
        for file in fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            if transfer(&file.path(), &self.dir) {
                let _ = fs::remove_file(file.path());
            }
        }
        let dir = stash();
        if !dir.exists() {
            return;
        }
        if let Err(e) = private(&dir) {
            eprintln!("Smooth clipboard: {e}");
            return;
        }
        self.st.stash = store::load(&dir.join("stash.json"));
        self.st.stash.items.retain(|i| match &i.kind {
            StashKind::Image(path) => managed(Path::new(path), &dir) && Path::new(path).symlink_metadata().is_ok_and(|m| m.is_file()),
            _ => true,
        });
    }
    fn save_stash(&mut self, removed: Vec<String>) {
        if self.testing {
            return;
        }
        let dir = stash();
        if let Err(e) = private(&dir).and_then(|()| store::save(&dir.join("stash.json"), &self.st.stash)) {
            eprintln!("Smooth clipboard save failed: {e}");
            return;
        }
        for file in removed {
            if managed(Path::new(&file), &dir) {
                let mut icons = self.st.icons.borrow_mut();
                for tag in ["preview:", crate::icons::BIG] {
                    icons.remove(&format!("{tag}{file}"));
                }
                let _ = fs::remove_file(file);
            }
        }
        if self.st.shot.is_some_and(|s| self.st.stash.get(s.id).is_none()) {
            self.st.shot = None;
            if self.panel == Some(What::Shot) {
                self.open(None);
            }
        }
        if self.panel == Some(What::Clips) {
            self.st.clips = self.st.stash.find(self.st.draft(Field::Clips), self.st.sort);
            self.st.selected = self.st.selected.min(self.st.clips.len().saturating_sub(1));
        }
    }
    pub(super) fn refresh_clips(&mut self) {
        self.st.clips = self.st.stash.find(self.st.draft(Field::Clips), self.st.sort);
        self.st.selected = self.st.newest();
        self.scroll = 0.;
    }
    fn remember(&mut self, kind: StashKind, picture: Option<Picture>) {
        let gone = self.st.stash.push(kind, util::now(), picture);
        self.save_stash(gone);
        if picture.is_some_and(|p| p.shot) && self.st.cfg.alerts.shots {
            self.st.shot = Some(Shot { id: self.st.stash.items[0].id, until: Instant::now() + Duration::from_secs(7), away: false });
        }
    }
    pub(super) fn clipboard(&mut self, v: &Value) -> bool {
        if self.testing {
            return false;
        }
        if v["type"] == "picked" {
            let color = string(&v["text"]);
            if color.len() == 7 && Color::parse(color).is_some() {
                self.send(json!({"type":"clipboard","text":color}));
                if self.st.cfg.feeds.clipboard {
                    self.remember(StashKind::Text(color.into()), None);
                }
                return true;
            }
            return false;
        }
        if let Some(p) = v["png"].as_str().map(Path::new) {
            if !transfer(p, &self.dir) {
                return false;
            }
            if !self.st.cfg.feeds.clipboard {
                let _ = fs::remove_file(p);
                return false;
            }
            let copied = keep_image(p, &stash(), v["shot"] == true);
            let _ = fs::remove_file(p);
            match copied {
                Ok((item, picture)) => self.remember(item, Some(picture)),
                Err(e) => {
                    eprintln!("Smooth clipboard image: {e}");
                    return false;
                }
            }
        } else if self.st.cfg.feeds.clipboard {
            let Some(kind) = incoming(v) else { return false };
            self.remember(kind, None);
        } else {
            return false;
        }
        true
    }
    fn send_clip(&mut self, kind: &StashKind) -> io::Result<()> {
        if self.testing {
            return Ok(());
        }
        let msg = match kind {
            StashKind::Text(text) | StashKind::Code { code: text, .. } => json!({"type":"clipboard","text":text}),
            StashKind::Files(paths) => json!({"type":"clipboard","files":paths}),
            StashKind::Image(path) => {
                if !managed(Path::new(path), &stash()) {
                    return Err(io::Error::other("invalid clipboard path"));
                }
                let data = checked_png(Path::new(path))?;
                let file = self.dir.join(format!("clipboard-{}.png", glib::uuid_string_random()));
                store::write_atomic(&file, &data)?;
                json!({"type":"clipboard","png":file})
            }
        };
        self.send(msg);
        Ok(())
    }
    pub(super) fn expire_shot(&mut self) -> bool {
        if self.st.shot.is_some_and(|s| s.until <= Instant::now()) && self.panel != Some(What::Shot) {
            self.st.shot = None;
            return true;
        }
        false
    }
    pub(super) fn clip_act(&mut self, a: &Act) -> bool {
        match a {
            Act::StashClear => {
                let gone = self.st.stash.clear();
                self.save_stash(gone);
            }
            Act::StashDelete(id) => {
                let gone = self.st.stash.remove(*id);
                self.save_stash(gone);
            }
            Act::StashPin(id) => {
                if let Some(item) = self.st.stash.items.iter_mut().find(|i| i.id == *id) {
                    item.pinned ^= true;
                }
                self.save_stash(vec![]);
                if self.panel == Some(What::Clips) {
                    self.st.selected = self.st.clips.iter().position(|key| key == id).unwrap_or(0);
                }
            }
            Act::Sort(sort) => {
                self.st.sort = *sort;
                self.refresh_clips();
            }
            Act::Paste(id) | Act::StashCopy(id) => {
                if let Some(kind) = self.st.stash.get(*id).map(|i| i.kind.clone()) {
                    match self.send_clip(&kind) {
                        Ok(()) => {
                            self.open(None);
                            self.remember(kind, None);
                        }
                        Err(e) => eprintln!("Smooth clipboard copy: {e}"),
                    }
                }
            }
            Act::Copy(text) => {
                if !self.testing {
                    self.send(json!({"type":"clipboard","text":text}));
                }
                if !self.testing && self.st.cfg.feeds.clipboard {
                    self.remember(StashKind::Text(text.clone()), None);
                }
                self.open(None);
            }
            Act::CopyCode => {
                if !self.testing {
                    if let Some(code) = self.st.code.as_mut() {
                        code.copied = true;
                        code.until = Instant::now() + Duration::from_millis(1800);
                        let digits = code.digits.clone();
                        self.send(json!({"type":"clipboard","text":digits}));
                    }
                }
            }
            Act::Url(u) if u.starts_with("ms-screenclip:") => {
                self.open(None);
                if !self.testing {
                    self.send(json!({"type":"screenshot"}));
                }
            }
            Act::ColorPicker => {
                self.open(None);
                if !self.testing {
                    self.send(json!({"type":"pick-color"}));
                }
            }
            Act::Edit(path) if managed(Path::new(path), &stash()) => {
                if let Ok(Pixels { w, h, bgra }) = image::load(path, 0) {
                    self.open(None);
                    self.markup = Some(Markup::new(Bitmap::new(w, h, bgra)));
                }
            }
            _ => return false,
        }
        true
    }
    pub(super) fn clip_key(&mut self, v: &Value) -> bool {
        let key = string(&v["key"]);
        let ctrl = v["ctrl"] == true;
        if let Some(editor) = self.markup.as_mut() {
            match key {
                "Escape" => self.open(None),
                "z" if ctrl => {
                    editor.strokes.pop();
                    editor.drawing = false;
                }
                "Return" | "KP_Enter" => self.finish_drawing(),
                _ => {}
            }
            return true;
        }
        if self.panel != Some(What::Clips) || self.focus.is_some() {
            return false;
        }
        let grid = self.st.sort == Sort::Pictures;
        let row = if grid { COLS } else { 1 };
        let last = self.st.clips.len().saturating_sub(1);
        let at = self.st.selected;
        let to = match key {
            "Up" => at.saturating_sub(row),
            "Down" => (at + row).min(last),
            "Left" if grid => at.saturating_sub(1),
            "Right" if grid => (at + 1).min(last),
            "Page_Up" | "Prior" => at.saturating_sub(row * PAGE),
            "Page_Down" | "Next" => (at + row * PAGE).min(last),
            "Home" if ctrl => 0,
            "End" if ctrl => last,
            "Tab" | "ISO_Left_Tab" if ctrl => {
                let n = Sort::ALL.len();
                let i = Sort::ALL.iter().position(|s| *s == self.st.sort).unwrap_or_default();
                let step = if v["shift"] == true { n - 1 } else { 1 };
                self.act(Act::Sort(Sort::ALL[(i + step) % n]));
                return true;
            }
            _ => {
                let Some(&id) = self.st.clips.get(at) else { return false };
                let text = self.st.drafts.get(&Field::Clips);
                match key {
                    "p" if ctrl => self.act(Act::StashPin(id)),
                    "c" | "Return" | "KP_Enter" if ctrl => self.act(Act::StashCopy(id)),
                    "Delete" if text.is_none_or(|t| t.selected().is_empty() && t.caret == t.len()) => self.act(Act::StashDelete(id)),
                    _ => return false,
                }
                return true;
            }
        };
        self.st.selected = to;
        // The row centres match the shared clipboard view's grid and list.
        let y = (to / row) as f32 * if grid { 138. } else { 56. };
        self.scroll = (y - 150.).clamp(0., self.max_scroll);
        true
    }
}

// The brush stores points relative to the source image. Drawing at fractional
// monitor scale still exports at the full resolution of the original capture.
pub(super) struct Markup {
    image: Rc<Bitmap>,
    strokes: Vec<Vec<(f32, f32)>>,
    drawing: bool,
    canvas: Rect,
    buttons: [Rect; 3],
}
impl Markup {
    fn new(image: Rc<Bitmap>) -> Self {
        Self { image, strokes: vec![], drawing: false, canvas: Rect::default(), buttons: [Rect::default(); 3] }
    }
    fn point(&mut self, x: f32, y: f32) {
        let c = self.canvas;
        let at = (((x - c.x) / c.w).clamp(0., 1.), ((y - c.y) / c.h).clamp(0., 1.));
        if let Some(line) = self.strokes.last_mut() {
            if line.len() < 16384 && line.last() != Some(&at) {
                line.push(at);
            }
        }
    }
    fn paint(&self, p: &mut Painter, area: Rect) {
        p.image_fit(&self.image, area, 1.);
        p.clip(area);
        let radius = (area.w / self.canvas.w * 2.).max(0.6);
        let dot = |x, y| p.circle(x, y, radius, rgb(0xfa3948));
        for line in &self.strokes {
            let mut last: Option<(f32, f32)> = None;
            for &(u, v) in line {
                let (x, y) = (area.x + u * area.w, area.y + v * area.h);
                if let Some((a, b)) = last {
                    let n = ((x - a).hypot(y - b) / radius).ceil() as u32;
                    for i in 1..n {
                        let t = i as f32 / n as f32;
                        dot(a + (x - a) * t, b + (y - b) * t);
                    }
                }
                dot(x, y);
                last = Some((x, y));
            }
        }
        p.unclip();
    }
}
impl Shell {
    pub(super) fn draw_input(&mut self, v: &Value) -> bool {
        let Some(editor) = self.markup.as_mut() else { return false };
        let (x, y) = (number(&v["x"]), number(&v["y"]));
        match string(&v["kind"]) {
            "down" if editor.canvas.contains(x, y) && editor.strokes.len() < 512 => {
                editor.strokes.push(vec![]);
                editor.drawing = true;
                editor.point(x, y);
            }
            "move" if editor.drawing => editor.point(x, y),
            "up" if editor.drawing => {
                editor.point(x, y);
                editor.drawing = false;
            }
            "up" => match editor.buttons.iter().position(|b| b.contains(x, y)) {
                Some(0) => self.open(None),
                Some(1) => {
                    editor.strokes.pop();
                }
                Some(2) => self.finish_drawing(),
                _ => return false,
            },
            _ => return false,
        }
        true
    }

    pub(super) fn annotate(&mut self) -> io::Result<Value> {
        let mut edit = self.markup.take().unwrap();
        let mut scene = self.scene()?;
        let Some(m) = self.monitors.get(self.st.monitor as usize) else { return Ok(scene) };
        let max_w = (m.w - 48.).clamp(96., 960.);
        let max_h = (m.h - 138.).clamp(24., 720.);
        let k = (max_w / edit.image.w as f32).min(max_h / edit.image.h as f32).min(4.);
        let (w, h) = (edit.image.w as f32 * k, edit.image.h as f32 * k);
        let box_w = w.max(max_w.min(360.)) + 24.;
        let box_h = h + 72.;
        let panel = rect(m.x, m.y, m.w, m.h).center(box_w, box_h);
        let area = rect((box_w - w) / 2., 12., w, h);
        edit.canvas = area.offset(panel.x, panel.y);
        let buttons = rect(12., box_h - 48., box_w - 24., 36.).columns(3, 8.);
        for (i, b) in buttons.iter().enumerate() {
            edit.buttons[i] = b.offset(panel.x, panel.y);
        }
        let labels = [tr("Cancel"), "Ctrl + Z", tr("Copy")];
        let mut spots = vec![];
        let pal = self.st.pal;
        let scale = m.scale.clamp(1., 2.);
        let (width, height) = ((box_w * scale).ceil() as u32, (box_h * scale).ceil() as u32);
        let bgra = self.gfx.offscreen(width, height, scale, |p| {
            p.glass(p.area(), 18., &pal, false);
            edit.paint(p, area);
            for (i, b) in buttons.iter().enumerate() {
                p.fill(*b, 12., if i == 2 { pal.accent } else { pal.track });
                p.text(labels[i], *b, TextStyle { size: 13., weight: 600, color: if i == 2 { pal.on_accent } else { pal.text }, align: Align::Center, wrap: false });
                spots.push(json!({"x":b.x,"y":b.y,"w":b.w,"h":b.h,"label":labels[i]}));
            }
        })?;
        let file = self.dir.join(format!("layer-edit-{}.png", glib::uuid_string_random()));
        image::save_png(&file, &Pixels { w: width, h: height, bgra })?;
        self.frames.insert(file.clone());
        scene["keyboard"] = json!(!self.testing);
        scene["layers"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"markup","monitor":self.st.monitor,"path":file,"x":panel.x,"y":panel.y,"w":panel.w,"h":panel.h,"radius":18,"label":tr("Draw on it"),"spots":spots}));
        self.markup = Some(edit);
        Ok(scene)
    }

    fn finish_drawing(&mut self) {
        let Some(edit) = self.markup.as_ref() else { return };
        let (w, h) = (edit.image.w, edit.image.h);
        let file = self.dir.join(format!("clipboard-{}.png", glib::uuid_string_random()));
        let result = self.gfx.offscreen(w, h, 1., |p| edit.paint(p, p.area())).and_then(|bgra| image::save_png(&file, &Pixels { w, h, bgra })).and_then(|()| keep_image(&file, &stash(), true));
        let _ = fs::remove_file(file);
        match result {
            Ok((kind, info)) => {
                self.open(None);
                if let Err(e) = self.send_clip(&kind) {
                    eprintln!("Smooth clipboard: {e}");
                }
                self.remember(kind, Some(info));
            }
            Err(e) => eprintln!("Smooth could not save drawing: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_untrusted_paths_and_invalid_file_lists() {
        let dir = Path::new("/private");
        let name = "clipboard-10b459f0-691c-4d40-8b4f-cfa0539f7fc6.png";
        assert!(transfer(&dir.join(name), dir));
        assert!(!transfer(&dir.join("..").join(name), dir));
        assert!(!transfer(&dir.join("layer-1234.png"), dir));
        assert!(!managed(&dir.join("user.png"), dir));
        assert!(incoming(&json!({"files":["/etc/a","relative"]})).is_none());
        assert_eq!(incoming(&json!({"text":"Zażółć"})), Some(StashKind::Text("Zażółć".into())));
    }
    #[test]
    fn image_history_deduplicates_and_keeps_private() {
        let temp = std::env::temp_dir().join(format!("smooth-{}", glib::uuid_string_random()));
        let dest = temp.join("stash");
        private(&temp).unwrap();
        let path = temp.join("shot.png");
        fs::write(&path, b"invalid").unwrap();
        assert!(keep_image(&path, &dest, true).is_err());
        image::save_png(&path, &Pixels { w: 4, h: 3, bgra: vec![255; 48] }).unwrap();
        let (a, info) = keep_image(&path, &dest, true).unwrap();
        let (b, _) = keep_image(&path, &dest, false).unwrap();
        assert_eq!(a, b);
        assert_eq!((info.w, info.h, info.shot), (4, 3, true));
        assert_eq!(dest.metadata().unwrap().permissions().mode() & 0o077, 0);
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 1);
        fs::remove_dir_all(temp).unwrap();
    }
    #[test]
    fn brush_preserves_resolution_and_undo() {
        let gfx = Gfx::new().unwrap();
        let mut edit = Markup::new(Bitmap::new(64, 32, vec![255; 64 * 32 * 4]));
        edit.canvas = rect(5., 7., 32., 16.);
        edit.strokes.push(vec![]);
        edit.point(5., 15.);
        edit.point(37., 15.);
        let render = |edit: &Markup| gfx.offscreen(64, 32, 1., |p| edit.paint(p, p.area())).unwrap();
        let painted = render(&edit);
        assert!(painted[(16 * 64 + 32) * 4] < 100);
        edit.strokes.pop();
        assert!(render(&edit).iter().all(|&c| c == 255));
    }
}
