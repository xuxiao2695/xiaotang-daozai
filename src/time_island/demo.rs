//! 演示图标和时间轴共用同一组天气，点击图标就能跳到对应的刻度。
use super::{paint, weather, Card, Color32, MOON, SUN_LIGHT};
use crate::weather_ui::{icon, sunrise_glyph, wind_glyph};

// 从 14:00 起的刻度、天气代码、气温和降水概率。
const PRESETS: [(usize, u8, i8, u32); 13] = [
    (0, 0, 24, 0),
    (2, 1, 24, 5),
    (4, 3, 22, 20),
    (6, 45, 19, 5),
    (8, 51, 18, 55),
    (10, 61, 17, 75),
    (12, 2, 21, 20),
    (16, 80, 19, 80),
    (20, 95, 16, 95),
    (22, 2, 13, 10),
    (24, 3, 9, 20),
    (28, 71, 1, 90),
    (32, 0, 0, 0),
];

fn current(step: usize) -> usize {
    PRESETS.partition_point(|&(start, ..)| start <= step) - 1
}

fn label(i: usize) -> &'static str {
    let (start, code, ..) = PRESETS[i];
    match start {
        12 => crate::tr!("日落", "Sunset"),
        22 => crate::tr!("夜间多云", "Cloudy night"),
        24 => crate::tr!("大风", "Wind"),
        32 => crate::tr!("晴夜", "Clear night"),
        _ => weather::describe(code),
    }
}

pub(super) fn title(step: usize) -> String {
    let i = current(step);
    crate::tr!("天气演示  ·  {}  {}/{}", "Demo  ·  {}  {}/{}";label(i),i+1,PRESETS.len())
}

pub(super) fn hour(step: usize) -> weather::Hour {
    let (start, code, temp, rain) = PRESETS[current(step)];
    weather::Hour {
        at: (step / 4) as i64 * 3600,
        hour: 14 + (step / 4) as u32,
        day: step < 16,
        temp: Some(temp as f32),
        rain: Some(rain),
        wind_scale: Some(if start == 24 { 6 } else { 2 }),
        code: Some(code),
        ..Default::default()
    }
}

pub(super) fn strip(c: &Card, step: &mut usize) {
    let selected = current(*step);
    let w = 26.;
    c.fill(
        36.,
        221.,
        347.,
        28.,
        14.,
        Color32::from_rgba_unmultiplied(12, 20, 43, 190),
    );
    for (i, &(start, code, ..)) in PRESETS.iter().enumerate() {
        let x = 209.5 + (i as f32 - 6.) * w;
        let button = c
            .hit(x - w / 2., 222., w, 26., ("demo-weather", i))
            .on_hover_cursor(eframe::egui::CursorIcon::PointingHand)
            .on_hover_ui(|ui| {
                ui.label(format!(
                    "{:02}:{:02}  {}",
                    14 + start / 4,
                    start % 4 * 15,
                    label(i)
                ));
            });
        if i == selected || button.hovered() {
            c.circle(
                x,
                235.,
                11.,
                Color32::from_white_alpha(if i == selected { 46 } else { 24 }),
            );
        }
        if i == selected {
            c.ring(x, 235., 11., 1., paint::alpha(SUN_LIGHT, 0.92));
        }
        match start {
            12 => sunrise_glyph(c, x, 235., 0.25, SUN_LIGHT),
            24 => wind_glyph(c, x, 235., MOON),
            _ => icon(c, x, 235., 14.5, weather::kind(code, start < 16)),
        }
        if button.clicked() {
            *step = start;
            c.ui.ctx().request_repaint();
        }
    }
}
