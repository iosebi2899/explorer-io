//! Playable video and audio for Quick Look and the preview pane.
//!
//! Media Foundation's Media Engine decodes on the GPU and hands over each
//! picture scaled to the size it is shown at; it is drawn as an egui
//! texture, with play/pause, the seek bar, time and volume underneath.
//! One player exists at a time; a frame that doesn't draw it drops it,
//! which stops playback.

use std::path::{Path, PathBuf};
use std::time::Duration;

use egui::{pos2, vec2, Align2, Color32, ColorImage, FontId, Rect, Sense, Stroke, TextureHandle, TextureOptions, Ui};
use eio_shell::video::VideoPlayer;

use crate::{glyph, theme};

pub use eio_shell::video::is_media;

const BAR_H: f32 = 40.0;

pub struct Media {
    player: Option<(PathBuf, VideoPlayer)>,
    /// Set when this frame drew the player.
    used: bool,
    /// Seek position held while the user drags the bar.
    dragging: Option<Duration>,
    pub volume: f32,
    pub muted: bool,
    /// Whether the last frame's owner wanted autoplay (Quick Look) or not (pane).
    autoplay_owner: bool,
    /// The latest picture of the current video.
    texture: Option<TextureHandle>,
}

impl Default for Media {
    fn default() -> Self {
        Self { player: None, used: false, dragging: None, volume: 0.8, muted: false, autoplay_owner: false, texture: None }
    }
}

impl Media {
    /// Call once per frame after everything is drawn: a player nobody drew is closed.
    pub fn end_frame(&mut self, ctx: &egui::Context) {
        // Leaving the window (another app focused, minimised) stops playback.
        if !ctx.input(|i| i.focused) {
            if let Some((_, p)) = &mut self.player {
                if p.is_playing() {
                    p.pause();
                }
            }
        }
        if !self.used {
            self.player = None;
            self.dragging = None;
            self.texture = None;
        }
        self.used = false;
    }

    fn ensure(&mut self, path: &Path, autoplay: bool) -> Result<(), String> {
        if self.player.as_ref().is_none_or(|(p, _)| p != path) {
            self.player = None;
            self.dragging = None;
            self.texture = None;
            let mut p = VideoPlayer::open(path, autoplay).map_err(|e| e.message())?;
            p.set_volume(self.volume);
            p.set_muted(self.muted);
            self.player = Some((path.to_path_buf(), p));
        }
        Ok(())
    }

    /// Draw the player for `path` in `rect`: video above, controls below.
    /// Returns false when the file can't be played (the caller can show
    /// its usual preview instead).
    pub fn show(&mut self, ui: &mut Ui, path: &Path, rect: Rect, autoplay: bool) -> bool {
        self.used = true;
        let (volume, muted) = (self.volume, self.muted);
        let reused = self.player.as_ref().is_some_and(|(p, _)| p == path);
        if let Err(e) = self.ensure(path, autoplay) {
            error_box(ui, rect, &e);
            return false;
        }
        // Handing over between the pane and Quick Look: Quick Look (Space)
        // starts playback, going back to the pane pauses it.
        if reused && autoplay != self.autoplay_owner {
            if let Some((_, p)) = &mut self.player {
                if autoplay {
                    p.play();
                } else {
                    p.pause();
                }
            }
        }
        self.autoplay_owner = autoplay;
        let Self { player: slot, dragging, volume: vol_ref, muted: mute_ref, texture, .. } = self;
        let player = &mut slot.as_mut().expect("player was just opened").1;
        if let Some(e) = player.error() {
            error_box(ui, rect, &e);
            return false;
        }

        let video_rect = Rect::from_min_max(rect.min, pos2(rect.max.x, rect.max.y - BAR_H - 6.0));
        let bar = Rect::from_min_max(pos2(rect.min.x, rect.max.y - BAR_H), rect.max);
        let p = ui.painter();
        p.rect_filled(video_rect, 8.0, Color32::from_rgb(0x10, 0x10, 0x10));
        // A click on the picture plays/pauses.
        if ui.interact(video_rect, ui.id().with("media_surface"), Sense::click()).clicked() {
            if player.is_playing() {
                player.pause();
            } else {
                player.play();
            }
        }

        if player.has_video() {
            // Fit the picture's aspect inside the area, then place the native window there.
            let shown = match player.video_size() {
                Some((w, h)) if w > 0 && h > 0 => {
                    let s = (video_rect.width() / w as f32).min(video_rect.height() / h as f32);
                    Rect::from_center_size(video_rect.center(), vec2(w as f32 * s, h as f32 * s))
                }
                _ => video_rect,
            };
            // Ask for the picture at the size it is drawn (GPU-scaled).
            let ppp = ui.ctx().pixels_per_point();
            let (w, h) = ((shown.width() * ppp).round().max(2.0) as u32, (shown.height() * ppp).round().max(2.0) as u32);
            if let Some(f) = player.frame(w, h) {
                let img = ColorImage::from_rgba_unmultiplied([f.width as usize, f.height as usize], &f.rgba);
                match texture {
                    Some(t) => t.set(img, TextureOptions::LINEAR),
                    None => *texture = Some(ui.ctx().load_texture("media_frame", img, TextureOptions::LINEAR)),
                }
            }
            match texture.as_ref() {
                Some(t) => {
                    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                    ui.painter().image(t.id(), shown, uv, Color32::WHITE);
                }
                None => {
                    ui.painter().text(video_rect.center(), Align2::CENTER_CENTER, "Loading…", FontId::proportional(13.0), theme::TEXT_DIM);
                }
            }
        } else {
            p.text(video_rect.center(), Align2::CENTER_CENTER, glyph::MUSIC, glyph::font(56.0), theme::tint::ORANGE);
        }

        // ---- controls
        let playing = player.is_playing();
        let pos = dragging.or_else(|| player.position()).unwrap_or_default();
        let dur = player.duration().unwrap_or_default();
        let mut x = bar.left();
        let cy = bar.center().y;

        let play_rect = Rect::from_center_size(pos2(x + 18.0, cy), vec2(36.0, 32.0));
        let resp = ui.interact(play_rect, ui.id().with("media_play"), Sense::click());
        ui.painter().rect_filled(play_rect, 6.0, if resp.hovered() { theme::ACCENT } else { Color32::from_rgb(0x2c, 0x2c, 0x2c) });
        let icon_color = if resp.hovered() { theme::ON_ACCENT } else { theme::TEXT };
        ui.painter().text(play_rect.center(), Align2::CENTER_CENTER, if playing { glyph::PAUSE } else { glyph::PLAY }, glyph::font(14.0), icon_color);
        if resp.on_hover_text(if playing { "Pause" } else { "Play" }).clicked() {
            if playing {
                player.pause();
            } else {
                if dur > Duration::ZERO && pos + Duration::from_millis(200) >= dur {
                    player.seek(Duration::ZERO);
                }
                player.play();
            }
        }
        x += 44.0;

        let time = format!("{} / {}", fmt_time(pos), fmt_time(dur));
        let tg = ui.painter().layout_no_wrap(time, FontId::monospace(12.0), theme::TEXT_DIM);
        let tw = tg.size().x;
        ui.painter().galley(pos2(x, cy - tg.size().y / 2.0), tg, theme::TEXT_DIM);
        x += tw + 14.0;

        // Volume at the right end: mute button and a short slider.
        let vol_w = 80.0;
        let mute_rect = Rect::from_center_size(pos2(bar.right() - vol_w - 22.0, cy), vec2(30.0, 30.0));
        let seek_rect = Rect::from_min_max(pos2(x, cy - 10.0), pos2(mute_rect.left() - 10.0, cy + 10.0));

        // Seek bar.
        if seek_rect.width() > 30.0 {
            let id = ui.id().with("media_seek");
            let r = ui.interact(seek_rect, id, Sense::click_and_drag());
            let frac_at = |px: f32| ((px - seek_rect.left()) / seek_rect.width()).clamp(0.0, 1.0);
            if (r.dragged() || r.drag_started()) && dur > Duration::ZERO {
                if let Some(pp) = r.interact_pointer_pos() {
                    *dragging = Some(dur.mul_f32(frac_at(pp.x)));
                }
            }
            if r.drag_stopped() || (r.clicked() && dragging.is_none()) {
                if let (Some(pp), true) = (r.interact_pointer_pos(), dur > Duration::ZERO) {
                    player.seek(dur.mul_f32(frac_at(pp.x)));
                }
                *dragging = None;
            }
            let frac = if dur > Duration::ZERO { (pos.as_secs_f32() / dur.as_secs_f32()).clamp(0.0, 1.0) } else { 0.0 };
            let track = Rect::from_center_size(seek_rect.center(), vec2(seek_rect.width(), 4.0));
            let p = ui.painter();
            p.rect_filled(track, 2.0, Color32::from_rgb(0x33, 0x33, 0x33));
            p.rect_filled(Rect::from_min_size(track.min, vec2(track.width() * frac, 4.0)), 2.0, theme::ACCENT);
            let knob = pos2(track.left() + track.width() * frac, cy);
            let big = r.hovered() || r.dragged();
            p.circle(knob, if big { 7.0 } else { 5.5 }, theme::ACCENT, Stroke::new(2.0_f32, theme::BG));
            if r.hovered() && dur > Duration::ZERO {
                if let Some(h) = r.hover_pos() {
                    r.on_hover_text_at_pointer(fmt_time(dur.mul_f32(frac_at(h.x))));
                }
            }
        }

        let mresp = ui.interact(mute_rect, ui.id().with("media_mute"), Sense::click());
        if mresp.hovered() {
            ui.painter().rect_filled(mute_rect, 6.0, theme::hover());
        }
        let silent = muted || volume <= 0.0;
        ui.painter().text(mute_rect.center(), Align2::CENTER_CENTER, if silent { glyph::MUTE } else { glyph::VOLUME }, glyph::font(14.0), theme::TEXT);
        if mresp.on_hover_text(if muted { "Unmute" } else { "Mute" }).clicked() {
            *mute_ref = !muted;
            player.set_muted(*mute_ref);
        }
        let vol_rect = Rect::from_min_max(pos2(mute_rect.right() + 6.0, cy - 10.0), pos2(bar.right() - 4.0, cy + 10.0));
        let vr = ui.interact(vol_rect, ui.id().with("media_vol"), Sense::click_and_drag());
        if vr.dragged() || vr.clicked() {
            if let Some(pp) = vr.interact_pointer_pos() {
                *vol_ref = ((pp.x - vol_rect.left()) / vol_rect.width()).clamp(0.0, 1.0);
                *mute_ref = false;
                player.set_volume(*vol_ref);
                player.set_muted(false);
            }
        }
        let v = if *mute_ref { 0.0 } else { *vol_ref };
        let track = Rect::from_center_size(vol_rect.center(), vec2(vol_rect.width(), 4.0));
        let p = ui.painter();
        p.rect_filled(track, 2.0, Color32::from_rgb(0x33, 0x33, 0x33));
        p.rect_filled(Rect::from_min_size(track.min, vec2(track.width() * v, 4.0)), 2.0, theme::TEXT_DIM);
        p.circle_filled(pos2(track.left() + track.width() * v, cy), 5.0, theme::TEXT);
        vr.on_hover_text(format!("Volume {}%", (*vol_ref * 100.0).round()));

        ui.allocate_rect(rect, Sense::hover());
        // Keep the time and seek bar moving.
        // While playing, repaint at the video's pace (frames arrive ~60/s at most).
        ui.ctx().request_repaint_after(Duration::from_millis(if playing { 15 } else { 250 }));
        true
    }
}

fn error_box(ui: &mut Ui, rect: Rect, msg: &str) {
    ui.painter().rect_filled(rect, 8.0, Color32::from_rgb(0x10, 0x10, 0x10));
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, format!("Can't play this file.\n{msg}"), FontId::proportional(13.0), theme::TEXT_DIM);
    ui.allocate_rect(rect, Sense::hover());
}

pub fn fmt_time(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_time() {
        assert_eq!(fmt_time(Duration::from_secs(0)), "0:00");
        assert_eq!(fmt_time(Duration::from_secs(75)), "1:15");
        assert_eq!(fmt_time(Duration::from_secs(3725)), "1:02:05");
    }
}
