//! 测试版设置内的独立预览，复用原生表情、道具和拖动弹簧。
use super::{pointer_gaze, Card, Pet, PetState, MUSIC_PERIOD};
use eframe::egui::{self, Color32, Rect, Sense, Vec2};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scene { Battery, Heat, Sleep, Music, Gaze, Drag }

#[derive(Default)]
struct Preview {
    pet: Pet,
    last: Option<f64>,
    offset: f32,
    dragged: bool,
}

impl Preview {
    fn step(&mut self, scene: Scene, now: f64, pointer: Option<Vec2>, drag: Option<f32>, extent: f32) {
        let dt = self.last.replace(now).map_or(0.2, |t| (now - t).clamp(0.0, 0.08) as f32);
        let t = self.pet.age + dt;
        let mut gaze = [0.0; 2];
        let mut speed = 0.0;
        let state = match scene {
            Scene::Battery => PetState::Worried,
            Scene::Heat => PetState::Awake,
            Scene::Sleep => PetState::Sleeping,
            Scene::Music => {
                // 从戴好耳机的画面开始，在插入随机表情前循环。
                if self.pet.music_age == 0.0 || self.pet.music_age + dt >= MUSIC_PERIOD {
                    self.pet.music_age = 1.0;
                }
                PetState::Music
            }
            Scene::Gaze => {
                let p = pointer.unwrap_or_else(|| egui::vec2(145.0 * (t * 1.8).cos(), 40.0 * (t * 2.4).sin()));
                gaze = pointer_gaze(p.x, p.y);
                PetState::Awake
            }
            Scene::Drag => {
                self.dragged |= drag.is_some();
                let x = if self.dragged { self.offset + drag.unwrap_or_default() } else { extent * (t * 1.6).sin() };
                let x = x.clamp(-extent, extent);
                speed = (x - self.offset) / dt.max(0.001) / crate::model::ISLAND_OFFSET_MAX as f32;
                self.offset = x;
                PetState::Awake
            }
        };
        self.pet.environment(scene == Scene::Battery, [(scene == Scene::Heat).then_some(90.0), None],
            if scene == Scene::Sleep { 23 } else { 12 });
        // 不让闲置彩蛋盖住选中的道具。
        self.pet.expressions.clear();
        self.pet.follow_drag(speed, dt);
        self.pet.step(state, t as f64, dt, gaze, true);
    }
}

type Sample = (Scene, Arc<Mutex<Preview>>);

pub(crate) fn settings(ui: &mut egui::Ui) {
    let id = ui.make_persistent_id("pet-test-scenes");
    let mut sample = ui.data(|d| d.get_temp::<Sample>(id));
    let mut scene = sample.as_ref().map(|s| s.0);
    crate::extras::settings_hint(ui, crate::tr!("吉祥物测试场景 · 仅在此预览", "Mascot test scenes · Preview only"));
    let changed = crate::extras::settings_segmented(ui, &mut scene, &[
        (Some(Scene::Battery), crate::tr!("低电", "Battery")),
        (Some(Scene::Heat), crate::tr!("发热", "Heat")),
        (Some(Scene::Sleep), crate::tr!("盖被", "Sleep")),
        (Some(Scene::Music), crate::tr!("耳机", "Music")),
        (Some(Scene::Gaze), crate::tr!("跟随", "Gaze")),
        (Some(Scene::Drag), crate::tr!("拖动", "Drag")),
        (None, crate::tr!("恢复", "Reset")),
    ], 44.0);
    if changed {
        sample = scene.map(|s| (s, Arc::default()));
        ui.data_mut(|d| match &sample {
            Some(s) => d.insert_temp(id, s.clone()),
            None => d.remove::<Sample>(id),
        });
    }
    let Some((scene, sample)) = sample else { return };
    let drag = scene == Scene::Drag;
    let sense = if drag { Sense::drag() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 88.0), sense);
    if scene == Scene::Gaze {
        crate::extras::settings_hint(ui, crate::tr!("在预览区移动鼠标，看看岛仔的眼神。", "Move your pointer in the preview to guide Daozai’s eyes."));
    } else if drag {
        crate::extras::settings_hint(ui, crate::tr!("在预览区左右拖动，松手看岛仔回弹。", "Drag left or right here and release to see Daozai spring back."));
    }
    if changed { ui.scroll_to_rect(Rect::from_min_max(rect.min, ui.min_rect().right_bottom()), None); }
    if !ui.is_rect_visible(rect) || ui.input(|i| i.viewport().minimized == Some(true) || i.viewport().close_requested()) { return; }
    let mut preview = sample.lock().unwrap();
    let delta = (drag && response.dragged()).then(|| response.drag_delta().x);
    let pointer = response.hover_pos().map(|p| p - rect.center());
    if drag {
        response.on_hover_cursor(if delta.is_some() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
    }
    let size = egui::vec2(170.0, 78.0);
    let extent = ((rect.width() - size.x) * 0.5).clamp(0.0, 90.0);
    preview.step(scene, ui.input(|i| i.time), pointer, delta, extent);
    let island = Rect::from_center_size(rect.center() + egui::vec2(preview.offset, 0.0), size);
    ui.painter().rect_filled(island, 39.0, Color32::BLACK);
    let card = Card::new(ui, island.center_top(), island).scaled(0.0, 0.0, size.y / 30.0);
    let t = preview.pet.age;
    preview.pet.draw(&card, 0.0, t as f64, None);
    if crate::bar_layout::animations_enabled() {
        ui.ctx().request_repaint_after(Duration::from_millis(40));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pet::Prop;

    #[test]
    fn scenes_use_native_props_and_motion() {
        for (scene, prop) in [
            (Scene::Battery, Prop::Battery), (Scene::Heat, Prop::Fan), (Scene::Sleep, Prop::Blanket),
        ] {
            let mut preview = Preview::default();
            for frame in 0..250 {
                preview.step(scene, frame as f64 * 0.04, None, None, 90.0);
                assert_eq!(preview.pet.prop(), Some(prop));
                assert!(preview.pet.expressions.current().is_none());
            }
        }
        let mut music = Preview::default();
        music.step(Scene::Music, 0.0, None, None, 90.0);
        assert_eq!(music.pet.state, PetState::Music);
        assert!(music.pet.music_age >= 1.0);
        let mut gaze = Preview::default();
        gaze.step(Scene::Gaze, 0.0, Some(egui::vec2(-80.0, 30.0)), None, 90.0);
        assert!(gaze.pet.gaze[0] < 0.0 && gaze.pet.gaze[1] > 0.0);
        let mut drag = Preview::default();
        drag.step(Scene::Drag, 0.0, None, Some(500.0), 90.0);
        assert_eq!(drag.offset, 90.0);
        assert!(drag.pet.lean.pos < 0.0);
        for frame in 1..40 { drag.step(Scene::Drag, frame as f64 * 0.04, None, None, 90.0); }
        assert_eq!(drag.pet.lean.pos, 0.0);
    }

    #[test]
    fn hidden_preview_does_not_tick() {
        let ctx = egui::Context::default();
        let preview = Arc::new(Mutex::new(Preview::default()));
        for visible in [false, true, false] {
            let before = preview.lock().unwrap().last;
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let id = ui.make_persistent_id("pet-test-scenes");
                    ui.data_mut(|d| d.insert_temp(id, (Scene::Heat, preview.clone())));
                    if !visible { ui.set_clip_rect(Rect::NOTHING); }
                    settings(ui);
                });
            });
            assert_eq!(preview.lock().unwrap().last != before, visible);
        }
    }
}
