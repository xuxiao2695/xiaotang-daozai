//! 微缩海岸。地标位置固定，远景和水面铺满岛体，向上下两端渐隐。
use super::*;

use super::motion::Scene;
use std::sync::Arc;

#[derive(PartialEq)]
struct Background {
    rect: egui::Rect,
    dock: crate::model::Dock,
    radius: f32,
    shoulder: Option<(f32, f32)>,
    origin: egui::Pos2,
    scale: f32,
    colors: [Color32; 5],
    translucent: bool,
}

pub(super) struct Cache(Background, Arc<egui::Mesh>);

fn rgb(n: u32) -> Color32 {
    Color32::from_rgb((n >> 16) as u8, (n >> 8) as u8, n as u8)
}

pub(crate) struct Backdrop {
    pub slot: egui::layers::ShapeIdx,
    pub rect: egui::Rect,
    pub dock: crate::model::Dock,
    pub radius: f32,
    pub shoulder: Option<(f32, f32)>,
    pub palette: Option<crate::skin_paint::Palette>,
    pub translucent: bool,
}

// 天空和水色共用岛体轮廓。仅在长直边之间补点，整片底色只提交一个网格。
impl Backdrop {
    fn paint(
        &self,
        c: &Card,
        cache: &mut Option<Cache>,
        colors: [Color32; 5],
        shade: impl Fn(f32, f32) -> Color32,
    ) {
        use crate::shape;
        let key = Background {
            rect: self.rect,
            dock: self.dock,
            radius: self.radius,
            shoulder: self.shoulder,
            origin: c.pos(0., 0.),
            scale: c.s,
            colors,
            translucent: self.translucent,
        };
        let mut painter = c.ui.painter().clone();
        painter.multiply_opacity(c.painter.opacity());
        if let Some(Cache(_, mesh)) = cache.as_ref().filter(|v| v.0 == key) {
            painter.set(self.slot, egui::Shape::Mesh(mesh.clone()));
            return;
        }
        let dock = if self.shoulder.is_some() {
            self.dock
        } else {
            crate::model::Dock::Top
        };
        let (map, rect) = shape::EdgeMap::of(self.rect, dock);
        let (flare, h) = self.shoulder.unwrap_or_default();
        let mut rows = shape::sections(rect, flare, h, self.radius);
        if self.shoulder.is_none() {
            rows.retain(|r| r.0 >= rect.bottom() - self.radius);
            let top = rows
                .iter()
                .rev()
                .map(|&(y, l, r)| (2. * rect.center().y - y, l, r))
                .collect::<Vec<_>>();
            rows.splice(0..0, top);
        }
        let mut mesh = egui::Mesh::default();
        let cols = if dock.is_side() { 19 } else { 12 };
        let mut row = |y: f32, l: f32, r: f32| {
            for i in 0..=cols {
                let p = map.apply(egui::pos2(l + (r - l) * i as f32 / cols as f32, y));
                let local = c.to_local(p);
                let n = mesh.vertices.len() as u32;
                mesh.colored_vertex(p, shade(local.x, local.y));
                if i > 0 && n > cols {
                    mesh.add_triangle(n - cols - 2, n - cols - 1, n);
                    mesh.add_triangle(n - cols - 2, n, n - 1);
                }
            }
        };
        for pair in rows.windows(2) {
            let (ya, la, ra) = pair[0];
            let (yb, lb, rb) = pair[1];
            let steps = ((yb - ya) / 14.).ceil().max(1.) as u32;
            for j in 0..steps {
                let t = j as f32 / steps as f32;
                row(ya + (yb - ya) * t, la + (lb - la) * t, ra + (rb - ra) * t);
            }
        }
        let &(y, l, r) = rows.last().unwrap();
        row(y, l, r);
        let mesh = Arc::new(mesh);
        painter.set(self.slot, egui::Shape::Mesh(mesh.clone()));
        *cache = Some(Cache(key, mesh));
    }
}

// 沿横向连接山脊、海岸等不规则曲线，让前景在纵向自然过渡。
fn ribbon<const N: usize>(c: &Card, cols: impl Iterator<Item = (f32, [(f32, Color32); N])>) {
    let mut mesh = egui::Mesh::default();
    for (x, points) in cols {
        for (i, (y, color)) in points.into_iter().enumerate() {
            let n = mesh.vertices.len() as u32;
            mesh.colored_vertex(c.pos(x, y), color);
            if i > 0 && n > N as u32 {
                let prev = n - N as u32;
                mesh.add_triangle(prev - 1, n - 1, n);
                mesh.add_triangle(prev - 1, n, prev);
            }
        }
    }
    c.painter.add(egui::Shape::mesh(mesh));
}

pub(super) fn draw(c: &Card, s: Scene, t: f32, body: Backdrop, light: bool, cache: &mut Option<Cache>) {
    use crate::anim::smoothstep;
    let day = [0x2482dc, 0xfff4d8, 0x6fbfd5, 0x3379a4, 0x153654, 0x64844c];
    let sunset = [0x674997, 0xffb967, 0xffa469, 0x844c75, 0x281d40, 0xa95348];
    let storm = [0x253455, 0xa2bbd2, 0x536e95, 0x23385b, 0x121d36, 0x426078];
    let night = [0x131639, 0x8179bc, 0x504e8a, 0x2a2a62, 0x121434, 0x32365b];
    let [sky, haze, surf, deep, ink, turf] = std::array::from_fn(|i| {
        let sun = paint::mix(rgb(day[i]), rgb(sunset[i]), s.dusk);
        let cloudy = paint::mix(sun, rgb(storm[i]), s.cloud);
        let dark = paint::mix(rgb(night[i]), rgb(storm[i]), 0.28 * s.cloud);
        paint::mix(cloudy, dark, s.night)
    });
    let paper = body.palette.map_or(rgb(0x050917), |p| {
        Color32::from_rgb(p.paper[0], p.paper[1], p.paper[2])
    });
    let ground = if light {
        paint::mix(paper, haze, 0.15)
    } else {
        paint::mix(paper, ink, 0.43)
    };
    let top = if light {
        paint::mix(paper, sky, 0.15)
    } else {
        paint::mix(ground, sky, 0.3)
    };
    let lower = if light {
        paint::mix(paper, surf, 0.3)
    } else {
        paint::mix(ground, deep, 0.52)
    };
    let visibility = |x| 0.045 + 0.955 * smoothstep(81., 204., x);
    let high = paint::mix(top, sky, if light { 0.5 } else { 0.88 });
    body.paint(c, cache, [top, high, haze, lower, ground], |x, y| {
        let focus = visibility(x);
        let sky_t = smoothstep(-32., 82., y);
        let sunset = paint::mix(high, haze, sky_t * sky_t);
        let shore = paint::mix(lower, ground, smoothstep(119., 236., y + (x - 172.) * 0.09));
        let land = smoothstep(69., 129., y + 0.00065 * (x - 205.) * (x - 205.));
        let near = paint::mix(top, shore, smoothstep(-34., 140., y));
        let far = paint::mix(sunset, shore, land);
        let open = smoothstep(-41., 34., y) * (0.15 + 0.85 * focus);
        let tint = paint::mix(near, far, open);
        let strength = if body.translucent {
            0.46 + 0.51 * open * (1. - smoothstep(90., 205., y))
        } else {
            0.96
        };
        paint::alpha(tint, strength)
    });
    // 岛体上、下圆角只由底层网格绘制。其余物件落在中间的直边区域。
    let clip = c.painter.clip_rect();
    let (tl, br) = (c.to_local(clip.min), c.to_local(clip.max));
    let left = tl.x;
    let right = br.x;
    let y0 = (tl.y + body.radius).max(-4.);
    let y1 = (br.y - body.radius).min(194.);
    if y1 <= y0 {
        return;
    }
    let view = c.clipped(left, y0, right - left, y1 - y0);
    let c = &view;
    let mut seed = 7303u32;
    let mut random = || {
        seed = seed.wrapping_mul(16807).wrapping_add(11);
        (seed >> 16) as f32 / 65536.
    };
    let clear = 1. - s.cloud;
    let stars = s.night * clear;
    let sun_x = 193. + s.sun * 30.;
    let x = sun_x + (213. - sun_x) * s.night;
    for _ in 0..30 {
        let (x, y, r) = (
            144. + random() * (right - 150.),
            9. + random() * 52.,
            0.3 + random() * 0.65,
        );
        if stars > 0.01 {
            c.circle(
                x,
                y,
                r,
                paint::alpha(Color32::WHITE, stars * (0.68 + 0.23 * (t * 1.6 + x).sin())),
            );
        }
    }
    if stars > 0.01 {
        crate::weather_ui::sparkle(c, 269., 19., 3., paint::alpha(MOON, stars));
        crate::weather_ui::sparkle(c, 177., 35., 2.2, paint::alpha(MOON, stars));
    }
    let sky_view = c.clipped(4., -3., 363., 83.);
    for (x, y, r, glow, color, alpha) in [
        (
            sun_x,
            24. + (s.sun - 0.5).abs() * 88. + s.night * 16.,
            10.,
            rgb(0xffac42),
            rgb(0xfff7c8),
            clear * (1. - s.night),
        ),
        (213., 56. - 25. * s.night, 8., MOON, MOON, stars),
    ] {
        if alpha > 0.01 {
            sky_view.glow(x, y, (r * 5.7_f32).min(y + 2.), paint::alpha(glow, 0.65 * alpha));
            sky_view.circle(x, y, r, paint::alpha(color, alpha));
        }
    }
    for i in 0..12 {
        let drift = (t * 0.18 + i as f32).sin() * (6. + 9. * s.wind);
        let (x, y) = (153. + random() * 192. + drift, 8. + random() * 43.);
        let w = 21. + random() * 34.;
        let h = 2.4 + 3.6 * s.cloud;
        let alpha = if i >= 6 { s.cloud } else { 1. };
        if alpha < 0.01 {
            continue;
        }
        let cloud = paint::alpha(
            paint::mix(haze, sky, s.cloud),
            alpha * if light { 0.14 } else { 0.22 - 0.08 * s.night },
        );
        c.fill(x - w / 2., y, w, h, h / 2., cloud);
        c.fill(x - w * 0.26, y - h * 0.9, w * 0.55, h * 1.2, h / 2., cloud);
    }
    if s.thunder > 0.01 {
        // 电光止于远山，留在灯塔和文字之间。
        let bolt = sky_view.faded(s.thunder);
        let path = [
            (239., 13.), (228., 25.), (231., 28.), (217., 40.), (225., 38.),
            (215., 52.), (218., 53.), (207., 74.),
        ];
        bolt.glow(232., 28., 31., paint::alpha(rgb(0xb6aaff), 0.63));
        bolt.path(&path, 5., paint::alpha(rgb(0x9fbdff), 0.28));
        bolt.path(&path, 1.6, rgb(0xf0f4ff));
        bolt.path(&[(231., 28.), (245., 31.), (248., 39.), (256., 43.)], 1., rgb(0xcddfff));
        bolt.path(&[(215., 52.), (206., 54.), (201., 61.)], 0.8, rgb(0xcddfff));
    }
    for i in 0..2 {
        let mountains = if i == 0 {
            [
                (left, 48.),
                (90., 65.),
                (138., 51.),
                (177., 67.),
                (208., 72.),
                (252., 64.),
                (300., 50.),
                (right, 70.),
            ]
        } else {
            [
                (left, 48.),
                (85., 70.),
                (119., 62.),
                (155., 68.),
                (221., 75.),
                (247., 69.),
                (309., 66.),
                (right, 42.),
            ]
        };

        let color = paint::mix(deep, haze, if i == 0 { 0.54 } else { 0.26 });
        ribbon(
            c,
            mountains.into_iter().map(|(x, y)| {
                let tint = paint::alpha(color, visibility(x));
                (x, [(y, tint), (77., tint)])
            }),
        );
    }
    let columns = || (0..=28).map(|i| left + (right - left) * i as f32 / 28.);
    ribbon(
        c,
        columns().map(|x| {
            let a = visibility(x);
            (
                x,
                [
                    (77., paint::alpha(surf, a)),
                    (99., paint::alpha(deep, 0.8 * a)),
                    (130. + (x * 0.03).cos() * 8., Color32::TRANSPARENT),
                ],
            )
        }),
    );
    // 固定每一道波纹的相位，水面与倒影同向起伏。
    for i in 0..70 {
        let shine = i >= 48;
        let d = random() * 36.;
        let a = random();
        let phase = 1.9 * t + 0.31 * d + TAU * a;
        let swell = phase.sin();
        let w = (3. + random() * 16.) * (1. + 0.25 * swell);
        let start = if shine {
            x - w / 2. + (a - 0.5) * (d + 15.)
        } else {
            left + a * (right - left - 21.)
        };
        let px = start + 3.2 * swell;
        let y = 78. + d + 0.72 * phase.cos();
        let (color, opacity) = if shine {
            (
                paint::mix(rgb(0xffebae), MOON, s.night),
                clear * (0.64 + 0.19 * swell),
            )
        } else {
            (haze, visibility(px) * (0.3 + 0.13 * swell))
        };
        if opacity > 0.01 {
            c.seg(
                (px, y),
                (px + w, y),
                if shine { 1. } else { 0.76 },
                paint::alpha(color, opacity),
            );
        }
    }
    // 远雾遮山，近雾掠过塔脚。用移动的波峰带动厚薄变化，左侧文字下方保持通透。
    let fog_bank = |height: f32, spread: f32, speed: f32| {
        if s.fog <= 0.01 {
            return;
        }
        let mist = paint::mix(rgb(0xf4fcff), rgb(0xb6c9eb), s.night);
        ribbon(c, columns().map(|x| {
            let phase = (x - t * speed) * 0.054 + height;
            let roll = phase.sin();
            let swell = (phase * 1.65 + t * 0.25).cos();
            let y = height + 3.8 * roll + 1.7 * swell;
            let h = spread * (1. + 0.22 * swell);
            let a = s.fog * smoothstep(168., 224., x) * (0.42 + 0.22 * roll + 0.12 * swell);
            (x, [
                (y - h, Color32::TRANSPARENT),
                (y, paint::alpha(mist, a)),
                (y + h, Color32::TRANSPARENT),
            ])
        }));
    };
    fog_bank(47., 25., 10.);
    fog_bank(66., 21., 15.);
    c.poly(
        &[(242., 87.), (276., 78.), (303., 65.), (right, 53.), (right, 88.)],
        ink,
    );
    for i in 0..10 {
        let (x, b) = if i < 4 {
            (273. + i as f32 * 6., 81. - i as f32 * 2.)
        } else {
            (303. + i as f32 * 7., 70.)
        };
        let h = 15. + random() * 15.;
        for j in 0..3 {
            let r = h * (0.1 + j as f32 * 0.042);
            let top = b - h + j as f32 * h * 0.23;
            c.poly(&[(x, top), (x + r, top + h * 0.54), (x - r, top + h * 0.54)], ink);
        }
    }
    let lit = s.night.max(s.cloud).max(smoothstep(0.55, 0.92, s.dusk));
    let white = paint::mix(rgb(0xfff6e4), rgb(0xeed9cd), lit);
    let red = rgb(0xcf4846);
    if lit > 0.01 {
        let sweep = 10. * (t * 0.71).sin();
        let mut light = egui::Mesh::default();
        light.colored_vertex(c.pos(304., 33.), paint::alpha(rgb(0xffd387), lit * 0.44));
        light.colored_vertex(c.pos(180., 49. + sweep), Color32::TRANSPARENT);
        light.colored_vertex(c.pos(180., 30. + sweep), Color32::TRANSPARENT);
        light.add_triangle(0, 1, 2);
        c.painter.add(egui::Shape::mesh(light));
    }
    c.poly(&[(300., 38.), (308., 38.), (311., 69.), (297., 69.)], white);
    for y in [43., 57.] {
        let w = 4.4 + (y - 43.) * 0.1;
        c.poly(
            &[
                (304. - w, y),
                (304. + w, y),
                (304.6 + w, y + 5.),
                (303.4 - w, y + 5.),
            ],
            red,
        );
    }
    c.poly(
        &[(304., 38.), (308., 38.), (311., 69.), (305., 69.)],
        Color32::from_black_alpha(53),
    );
    c.fill(302., 51., 3., 4., 1., ink);
    c.fill(299., 29., 10., 9., 1., ink);
    c.fill(297., 37., 14., 2., 0.5, ink);
    c.poly(&[(304., 24.), (311., 30.), (297., 30.)], red);
    c.fill(301., 31., 6., 5., 0., SUN_LIGHT);
    if lit > 0.01 {
        c.glow(304., 33., 14., paint::alpha(SUN, 0.59 * lit));
        c.circle(304., 33., 2.3, paint::alpha(Color32::WHITE, lit));
    }
    for i in 0..3 {
        let (x, y) = (314. + i as f32 * 13., 70. - i as f32 * 1.5);
        c.fill(x, y - 8., 12., 8., 0., white);
        c.poly(&[(x - 1., y - 8.), (x + 6., y - 14.), (x + 13., y - 8.)], red);
        for k in [2., 8.] {
            c.fill(x + k, y - 6., 2.4, 4., 0., paint::mix(deep, SUN, lit));
        }
    }
    fog_bank(81., 12., 21.);
    let flight = (t + 3.5) % 16.;
    let birds = clear * (1. - s.night) * smoothstep(0., 1., flight) * (1. - smoothstep(6., 7.5, flight));
    if birds > 0.01 {
        for (dx, dy) in [(0., 0.), (10., -5.), (19., 2.)] {
            let x = 318. - flight * 23. + dx;
            let y = 25. + dy + 4. * (t * 0.83 + dx * 0.1).sin();
            let wing = 1. + 1.7 * (t * 6. + dx).sin();
            c.path(
                &[(x - 3.3, y - wing), (x, y), (x + 3.3, y - wing - 0.5)],
                1.05,
                paint::alpha(ink, birds),
            );
        }
    }

    let ground = |x: f32| 117. + 2.5 * ((x - 256.) * 0.033).sin() - ((x - 266.) * 0.2).max(0.);
    let base = if light { paint::mix(turf, haze, 0.32) } else { turf };
    let grass = paint::mix(base, SNOW, s.snow);
    let bank = if light { paint::mix(lower, deep, 0.31) } else { ink };
    ribbon(
        c,
        columns().map(|x| {
            let y = ground(x);
            let a = visibility(x);
            (
                x,
                [
                    (y, paint::alpha(grass, a)),
                    (y + 4., paint::alpha(grass, a)),
                    (y + 7., paint::alpha(bank, a)),
                    (y + 32. + (x * 0.02).cos() * 7., Color32::TRANSPARENT),
                ],
            )
        }),
    );
    // 前景起伏延续到时间轴下方，不在控件两侧截断。
    ribbon(
        c,
        columns().map(|x| {
            let crest = 145. + 10. * (x * 0.019).sin() - x * 0.027;
            let tint = if light { paint::mix(haze, surf, 0.44) } else { ink };
            (
                x,
                [
                    (crest, paint::alpha(tint, 0.22)),
                    (crest + 42., Color32::TRANSPARENT),
                ],
            )
        }),
    );
    for _ in 0..48 {
        let x = 126. + random() * (right - 129.);
        let y = ground(x) + 2.;
        let h = random() * 9.;
        let tip = x - 1. - s.wind * (2. + (t * 4. + x * 0.1).sin());
        c.seg((x, y), (tip, y - h), 1.2, grass);
        if h > 6. {
            c.circle(tip, y - h, 1., paint::mix(SUN_LIGHT, SNOW, s.snow));
        }
    }
    if s.rain + s.snow > 0.01 {
        for _ in 0..56 {
            let x = 147. + random() * (right - 151.);
            let seed = random();
            let size = random();
            let speed = 0.8 + size * 0.4;
            if s.snow > 0.01 {
                let y = 6. + (seed * 110. + t * speed * 17.) % 110.;
                c.circle(
                    x + (t * 1.4 + seed * TAU).sin() * 4.,
                    y,
                    0.6 + size * 1.2,
                    paint::alpha(Color32::WHITE, s.snow * 0.82),
                );
            }
            if s.rain > 0.01 {
                let y = 5. + (seed * 107. + t * speed * 88.) % 107.;
                let dx = 0.24 + s.wind * 0.34;
                let x = x + (56. - y) * dx;
                let len = 4. + size * 5.;
                c.seg(
                    (x, y),
                    (x - dx * len, y + len),
                    0.8,
                    paint::alpha(Color32::WHITE, s.rain * 0.44 * visibility(x)),
                );
            }
        }
    }
    companion(c, &s, t);
}

fn companion(c: &Card, s: &Scene, t: f32) {
    let lean = -s.wind * (3. + (t * 5.).sin() * 2.5);
    let hop = 5. * (PI * ((t + 6.) % 10. / 0.72).min(1.)).sin() * (1. - s.rain);
    let c = &c.shifted(256. + lean, 101. - hop);
    for x in [-9., 9.] {
        c.fill(x - 4., 10., 8., 6., 3., rgb(0x181628));
    }
    let c = &c.shifted(0., 0.83 * (t * 2.6).sin());
    if s.rain > 0.01 {
        let open = (s.rain * 3.).min(1.);
        let umbrella = c.scaled(-12., -17., 0.55 + open * 0.45).faded(open);
        umbrella.seg((-12., 7.), (-16., -47.), 2.4, SUN);
        let canopy: [_; 25] = std::array::from_fn(|i| {
            let a = PI + i as f32 * PI / 24.;
            (-15. + 25. * a.cos(), -18. + 25. * a.sin())
        });
        umbrella.poly(&canopy, SUN);
        let middle: [_; 17] = std::array::from_fn(|i| {
            let a = PI + i as f32 * PI / 16.;
            (-15. + 11. * a.cos(), -18. + 25. * a.sin())
        });
        umbrella.poly(&middle, SUN_LIGHT);
        for dx in [-22., -12., 0., 12., 22.] {
            umbrella.circle(-15. + dx, -18., 1.3, if dx == 0. { SUN_LIGHT } else { SUN });
        }
    }
    c.vgrad(-22., -13., 44., 26., 13., rgb(0x282538), rgb(0x090a14));
    c.stroke(-22., -13., 44., 26., 13., 0.8, Color32::from_white_alpha(98));
    for d in [-1., 1.] {
        let x = d * 7. - 1. + 1.4 * (1. - crate::anim::smoothstep(0.45, 1.05, ((t % 8.) - 4.).abs()));
        if (t + 1.6) % 4.7 < 0.16 {
            c.fill(x - 2.6, -1., 5.2, 1.7, 0.85, Color32::WHITE);
        } else if s.rain + s.wind > 0.12 {
            c.fill(x - 1.9, -5., 3.8, 8., 1.9, Color32::WHITE);
        } else {
            c.arc(x, -0.3, 3., PI, TAU, 2., Color32::WHITE);
        }
        c.fill(d * 12. - 3., 3., 5., 2.7, 1.3, rgb(0xff8da2));
    }
    if s.snow > 0.01 {
        let c = &c.faded(s.snow);
        // 雪沿两侧圆角垂下，左边堆得更厚，右边留一小簇垂雪。
        let cap = [
            (-20.5, -7.5, -6.7), (-20., -9.5, -6.1), (-19.2, -11., -6.),
            (-18.3, -12.2, -6.6), (-17.4, -13.1, -8.2), (-16., -14., -9.3),
            (-14., -14.7, -9.8), (-12., -14.9, -9.6), (-10., -15.4, -9.8),
            (-8., -16.6, -10.5), (-6., -17.3, -10.7), (-4., -17.5, -10.4),
            (-2., -17.2, -9.8), (0., -16.5, -9.6), (2., -15.9, -10.),
            (4., -15.8, -10.7), (6., -16.2, -11.), (8., -16.6, -10.8),
            (10., -16.5, -10.1), (11., -16.2, -9.2), (11.5, -16., -7.6),
            (12.3, -15.7, -7.), (13., -15.4, -7.2), (13.7, -15., -8.6),
            (14.5, -14.5, -9.2), (16., -13.7, -9.1), (17.5, -12.4, -8.3),
            (18.8, -10.8, -7.9), (19.7, -9., -8.2),
        ];
        ribbon(c, cap.into_iter().map(|(x, top, bottom)| {
            (x, [
                (top - 0.45, Color32::TRANSPARENT),
                (top + 0.35, Color32::WHITE),
                (top + (bottom - top) * 0.72, Color32::WHITE),
                (bottom, rgb(0xb8daf7)),
                (bottom + 0.6, Color32::TRANSPARENT),
            ])
        }));
        c.circle(36., 7., 9., SNOW);
        c.circle(36., -5., 6., Color32::WHITE);
        c.circle(34., -6., 1., Color32::BLACK);
        c.circle(38., -6., 1., Color32::BLACK);
        c.fill(29., -1., 14., 3., 1., rgb(0xea5840));
    }
}
