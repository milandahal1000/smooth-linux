//! The same views draw the pixels and declare all interactive regions.
use super::*;
use crate::{
    layout,
    ui::{Ctx, Spot},
    views,
};
use smooth_core::config::{Edge, Glass, Hide, Island};
use smooth_platform::image::{save_png, Pixels};
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct Monitor {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub scale: f32,
    pub primary: bool,
    // Work area used in preview mode beside existing desktop panels.
    pub top: f32,
    pub bottom: f32,
    pub conflict: bool,
}

pub struct Target {
    pub spot: Spot,
    pub monitor: isize,
    pub island: Option<Island>,
}
fn owner(w: &What) -> Option<Island> {
    match w {
        What::Home | What::Start | What::Code | What::Shot | What::Clips | What::Update => Some(Island::Pill),
        What::Quick(_) => Some(Island::Status),
        _ => None,
    }
}
impl Shell {
    pub fn scene(&mut self) -> io::Result<Value> {
        if self.markup.is_some() {
            return self.annotate();
        }
        let mut layers = Vec::new();
        self.targets.clear();
        self.panel_bounds = None;
        self.max_scroll = 0.;
        let factor = self.st.cfg.general.size.factor();
        let edge = self.st.cfg.bar.edge;
        let filter = std::env::var("SMOOTH_SCREEN").ok();
        let mut displays: Vec<_> = (0..self.monitors.len())
            .filter(|&index| self.st.cfg.bar.all_screens || index as isize == self.st.main)
            .filter(|&index| filter.as_ref().is_none_or(|v| v.split(',').any(|i| i.trim().parse::<usize>() == Ok(index))))
            .collect();
        // Monitor numbers can change on hotplug. Keep a usable bar and
        // route shortcuts to a visible screen even when the filter is stale.
        if displays.is_empty() && !self.monitors.is_empty() {
            displays.push(self.st.main as usize);
        }
        if !displays.contains(&(self.st.monitor as usize)) {
            self.st.monitor = displays.first().copied().unwrap_or_default() as isize;
        }
        let mut retained = std::collections::HashSet::new();
        for index in displays {
            let m = &self.monitors[index];
            let n = index as isize;
            let alongside = self.trial || m.conflict || !self.st.cfg.general.replace_taskbar;
            let (top, bottom) = if alongside { (m.top.clamp(0., m.h / 3.), m.bottom.clamp(0., m.h / 3.)) } else { (0., 0.) };
            let mut ctx = Ctx { monitor: n, w: m.w / factor, h: (m.h - top - bottom) / factor, apps: 0 };
            let panel = self.panel.as_ref().filter(|_| n == self.st.monitor);
            let size = panel.map(|w| views::size(&self.st, &self.gfx.shared, ctx, w));
            let grow = panel.and_then(owner).filter(|_| !self.st.cfg.bar.floating_panels).zip(size);
            let row = layout::islands(&self.st, &self.gfx.shared, &mut ctx, grow);
            let grow = grow.filter(|(i, _)| row.iter().any(|(j, _)| i == j));
            let mut items = Vec::new();
            for &(island, r) in &row {
                let w = if grow.is_some_and(|(i, _)| i == island) { panel.unwrap().clone() } else { What::Island(island) };
                items.push((format!("{index}-{island:?}"), w, r));
            }
            if let (Some(w), Some(size), None) = (panel, size, grow) {
                let from = owner(w).and_then(|i| row.iter().find(|(j, _)| *j == i).map(|(_, r)| *r)).unwrap_or_else(|| rect((self.at.0 - m.x) / factor, (self.at.1 - m.y - top) / factor, 0., 0.));
                let r = match w {
                    What::Settings(_) | What::Switcher | What::Welcome(_) => layout::middle(ctx, size),
                    What::Menu(_) => layout::at(&self.st, ctx, from.x, from.y, size),
                    _ => layout::popover(&self.st, ctx, from, size),
                };
                items.push((format!("{index}-panel"), w.clone(), r));
            }
            for (id, w, r) in items {
                if r.w < 1. || r.h < 1. {
                    continue;
                }
                let bar = matches!(w, What::Island(_));
                let island = if let What::Island(i) = w { Some(i) } else { None };
                let radius = views::radius(&w, r.h);
                let area = rect(0., 0., r.w, r.h);
                let scale = m.scale.clamp(1., 4.) * factor;
                let (width, height) = ((r.w * scale).ceil() as u32, (r.h * scale).ceil() as u32);
                let abs = r.scale(factor).offset(m.x, m.y + top);
                if !bar {
                    self.panel_bounds = Some(abs);
                }
                let global = |a: Rect| a.scale(factor).offset(abs.x, abs.y);
                let mut out = Default::default();
                let pixels = self.gfx.offscreen(width, height, scale, |p| {
                    if self.st.cfg.look.glass == Glass::Wallpaper && self.st.look.transparency {
                        if let Some(bg) = &self.backdrop {
                            let monitor = rect(m.x - abs.x, m.y - abs.y, m.w, m.h).scale(1. / factor);
                            p.wallpaper(bg, monitor, area, radius);
                        } else {
                            p.fill(area, radius, self.st.pal.solid);
                        }
                    }
                    p.glass(area, radius, &self.st.pal, false);
                    out = crate::render::layers_of_view(p, &self.st, ctx, &w, area, if bar { 0. } else { self.scroll }, bar);
                    for (j, s) in out.spots.iter().enumerate() {
                        let a = global(s.r);
                        if a.contains(self.pointer.0, self.pointer.1) || self.focus == Some(self.targets.len() + j) {
                            if let Some(rad) = s.glow {
                                p.fill(s.r, rad, self.st.pal.accent.alpha(0.16));
                            }
                        }
                    }
                })?;
                if let Some((body, total)) = out.body {
                    self.max_scroll = (total - body.h).max(0.);
                }
                let mut hasher = DefaultHasher::new();
                (width, height, &pixels).hash(&mut hasher);
                let path = self.dir.join(format!("layer-{:016x}.png", hasher.finish()));
                if !path.exists() {
                    save_png(&path, &Pixels { w: width, h: height, bgra: pixels })?;
                }
                retained.insert(path.clone());
                let mut spots = Vec::new();
                for mut spot in out.spots {
                    let a = spot.r;
                    spots.push(json!({"label":spot.label,"detail":spot.detail,"x":a.x*factor,"y":a.y*factor,"w":a.w*factor,"h":a.h*factor}));
                    spot.r = global(a);
                    self.targets.push(Target { spot, monitor: n, island });
                }
                let wave = out.wave.map(|(a, col)| {
                    json!({"x":a.x*factor,"y":a.y*factor,"h":a.h*factor,"w":a.w*factor,
                    "color":format!("#{:02x}{:02x}{:02x}",(col.r*255.)as u8,(col.g*255.)as u8,(col.b*255.)as u8)})
                });
                layers.push(json!({"id":id,"wave":wave,"monitor":index,"bar":bar,"path":path,"x":abs.x,"y":abs.y,"w":abs.w,"h":abs.h,"radius":radius*factor,"label":views::title(&self.st,&w),"spots":spots,"blur":self.st.cfg.look.glass==Glass::Live && self.st.look.transparency}));
                for sprite in out.sprites.iter().filter(|s| bar && s.magnify) {
                    let a = sprite.r;
                    let res = scale * 1.5;
                    let (w, h) = ((a.w * res).ceil() as u32, (a.h * res).ceil() as u32);
                    let bgra = self.gfx.offscreen(w, h, res, |p| crate::ui::draw_sprite(p, &self.st.pal, &sprite.draw, rect(0., 0., a.w, a.h)))?;
                    let mut hash = DefaultHasher::new();
                    (w, h, &bgra).hash(&mut hash);
                    let path = self.dir.join(format!("layer-{:016x}.png", hash.finish()));
                    if !path.exists() {
                        save_png(&path, &Pixels { w, h, bgra })?;
                    }
                    retained.insert(path.clone());
                    let a = global(a);
                    layers.push(json!({"id":format!("{id}-sprite-{}",sprite.key),"path":path,"monitor":index,"bar":true,"reactive":false,"sprite":true,"x":a.x,"y":a.y,"w":a.w,"h":a.h}));
                }
                for (window, a) in out.thumbs {
                    let a = global(a);
                    layers.push(json!({"id":format!("{id}-win-{window}"),"window":window,"monitor":index,"reactive":false,"x":a.x,"y":a.y,"w":a.w,"h":a.h,"radius":9.*factor}));
                }
            }
        }
        // Keep one previous generation while asynchronous image loads settle.
        for old in self.retired.difference(&retained) {
            if !self.frames.contains(old) {
                let _ = std::fs::remove_file(old);
            }
        }
        self.retired = std::mem::replace(&mut self.frames, retained);
        let cfg = &self.st.cfg;
        use smooth_core::config::{MotionSpeed, MotionStyle};
        use smooth_motion::{Motion, Speed, Style};
        let motion = Motion {
            style: match cfg.look.style {
                MotionStyle::Springy => Style::Springy,
                MotionStyle::Calm => Style::Calm,
            },
            speed: match cfg.look.speed {
                MotionSpeed::Relaxed => Speed::Relaxed,
                MotionSpeed::Normal => Speed::Normal,
                MotionSpeed::Snappy => Speed::Snappy,
            },
            reduced: !self.st.look.animations,
        };
        let active = !self.trial && !self.testing;
        let mut shortcuts = vec![];
        if active && cfg.general.win_key {
            shortcuts.extend(["start", "quick", "apps", "tray"]);
        }
        if active && cfg.general.alt_tab {
            shortcuts.push("switcher");
        }
        if active && cfg.general.clips_key && cfg.feeds.clipboard {
            shortcuts.push("clips");
        }
        let reserve = if cfg.bar.reserve_space && cfg.bar.hide == Hide::Never { (layout::STRIP * factor).ceil() } else { 0. };
        Ok(json!({
            "type": "scene",
            "layers": layers,
            "keyboard": self.panel_bounds.is_some() && !self.hover_preview && !self.testing,
            "clipboard": !self.testing && cfg.feeds.clipboard,
            "notifications": !self.testing && (cfg.home.notifications || cfg.alerts.in_pill || cfg.alerts.codes),
            "replace": active && cfg.general.replace_taskbar,
            "shortcuts": shortcuts,
            "reserve": reserve,
            "games": cfg.games.step_aside,
            "edge": if edge == Edge::Bottom { "bottom" } else { "top" },
            "hide": match cfg.bar.hide { Hide::Never => "never", Hide::Covered => "covered", Hide::Always => "always" },
            "duration": motion.content_in().as_millis(),
            "animations": self.st.look.animations,
            "magnify": cfg.bar.magnify,
        }))
    }
}
