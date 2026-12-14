//! 时光岛从本机与已同步的记录中合并安排，拖动和翻页共用排序结果。
use super::{clock_hours, example, local_time, paint, theme, weather, App, Card, Color32, H, SUN, W};
use crate::app::{CALENDAR_PAGE, TODO_PAGE};
use chrono::{Local, NaiveDate, NaiveTime, Timelike};
use eframe::egui;

#[cfg(test)]
#[path = "agenda_tests.rs"]
mod tests;

const ROWS: usize = 5;
type Key = (i64, bool, bool, Option<i64>);

#[derive(Clone)]
pub(super) enum Focus {
    Event(NaiveDate, String),
    Task(usize),
}

pub(super) struct Plan {
    pub(super) start: i64,
    pub(super) end: Option<i64>,
    pub(super) page: usize,
    stamp: String,
    title: String,
    focus: Option<Focus>,
}

impl Plan {
    fn upcoming(&self, at: i64) -> bool {
        self.start >= at || self.end.is_some_and(|end| end > at)
    }

    fn target(&self) -> Option<(usize, Focus)> {
        self.focus.clone().map(|focus| (self.page, focus))
    }
}

pub(super) struct Agenda {
    pub(super) key: Key,
    pub(super) checked: f64,
    pub(super) hours: Vec<weather::Hour>,
    pub(super) plans: Vec<Plan>,
    pub(super) pending: usize,
    extras: Vec<Plan>,
    demo: bool,
    local_clock: bool,
}

impl App {
    pub(super) fn island_agenda(&self, key: Key, checked: f64, forecast: &[weather::Hour]) -> Agenda {
        let (now, calendar, tasks, _) = key;
        let mut agenda = Agenda {
            key,
            checked,
            plans: Vec::new(),
            extras: Vec::new(),
            pending: 0,
            hours: Vec::new(),
            demo: self.time_island.demo,
            local_clock: false,
        };
        if agenda.demo {
            agenda.hours = example().into();
            agenda.add_examples();
            return agenda;
        }
        agenda.hours = clock_hours(now, forecast);
        if let Some(h) = forecast.first() {
            let local = local_time(h.at);
            agenda.local_clock = local.hour() != h.hour || local.minute() != 0;
        }
        let day = local_time(now).date_naive();
        if calendar {
            for entry in self.island_entries(day, now, now + 86400) {
                let event = entry.event;
                let key = crate::calendar_ui::entry_key(event);
                let date = local_time(event.start).date_naive().max(day);
                agenda.add(event.start, event.end, &event.title, Focus::Event(date, key), event.all_day);
            }
        }
        if tasks {
            let today = day.to_string();
            let tomorrow = day.succ_opt().unwrap();
            let next = tomorrow.to_string();
            for (i, item) in self.todos.items.iter().enumerate() {
                if item.scheduled_on(&today) && !item.done_for(&today) {
                    agenda.pending += 1;
                    agenda.task(i, item.due.as_deref(), &item.text, day, item.is_repeating());
                }
                if item.is_repeating() && item.due.is_some() && item.scheduled_on(&next) && !item.done_for(&next) {
                    agenda.task(i, item.due.as_deref(), &item.text, tomorrow, true);
                }
            }
            for (i, item) in self.synced_tasks().enumerate().filter(|(_, t)| !t.completed) {
                agenda.pending += 1;
                agenda.task(self.todos.items.len() + i, item.due.as_deref(), &item.title, day, false);
            }
        }
        agenda.plans.sort_by_key(|p| p.start);
        agenda
    }

    pub(super) fn open_island_plan(&mut self, page: usize, focus: Focus) {
        match focus {
            Focus::Event(day, key) => {
                self.calendar.agenda = false;
                self.select_calendar_day(day);
                self.calendar.view.focus = Some(key);
                self.calendar.view.scroll_to_focus = true;
            }
            Focus::Task(index) => {
                self.todo_first = if index < self.todos.items.len() {
                    self.todos.display_order(&self.today).iter().position(|&i| i == index).unwrap_or(0)
                } else {
                    index
                };
            }
        }
        self.show_page(page);
    }
}

impl Agenda {
    fn add_examples(&mut self) {
        for (hour, page, title) in [
            (14, CALENDAR_PAGE, crate::tr!("脚本讨论", "Script review")),
            (16, CALENDAR_PAGE, crate::tr!("剪片", "Edit video")),
            (17, TODO_PAGE, crate::tr!("导出成片", "Export video")),
            (17, CALENDAR_PAGE, crate::tr!("封面确认", "Cover review")),
            (18, CALENDAR_PAGE, crate::tr!("出门聚餐", "Dinner")),
            (20, TODO_PAGE, crate::tr!("河边散步", "Riverside walk")),
        ] {
            self.plans.push(Plan {
                start: (hour - 14) * 3600,
                end: (hour == 16).then_some(3 * 3600 + 900),
                stamp: format!("{hour}:00"),
                title: title.into(),
                page,
                focus: None,
            });
        }
        for (page, stamp, title) in [
            (CALENDAR_PAGE, crate::tr!("全天", "All day"), crate::tr!("摄影展", "Photo exhibition")),
            (TODO_PAGE, "", crate::tr!("整理素材", "Sort footage")),
        ] {
            self.extras.push(Plan { start: 0, end: None, stamp: stamp.into(), title: title.into(), page, focus: None });
        }
    }

    fn task(&mut self, index: usize, due: Option<&str>, title: &str, day: NaiveDate, repeat: bool) {
        let focus = Focus::Task(index);
        let Some(due) = due else {
            self.extras.push(Plan {
                start: self.key.0,
                end: None,
                stamp: String::new(),
                title: title.into(),
                page: TODO_PAGE,
                focus: Some(focus),
            });
            return;
        };
        let date = if repeat {
            day
        } else if let Some(date) = due.get(..10).and_then(|d| d.parse::<NaiveDate>().ok()) {
            date
        } else {
            return;
        };
        // 同步待办可以只有日期，没有具体时分。
        let time = due.get(11..16).and_then(|s| NaiveTime::parse_from_str(s, "%H:%M").ok());
        let Some(t) = date.and_time(time.unwrap_or_default()).and_local_timezone(Local).earliest() else {
            return;
        };
        if t.timestamp() <= self.key.0 + 86400 && (t.timestamp() >= self.key.0 || time.is_none() && date == day) {
            self.add(t.timestamp(), None, title, focus, time.is_none());
        }
    }

    fn add(&mut self, start: i64, end: Option<i64>, title: &str, focus: Focus, all_day: bool) {
        let at = local_time(start);
        let tomorrow = at.date_naive() > local_time(self.key.0).date_naive();
        let mut stamp = if tomorrow { crate::tr!("明天 ", "Tomorrow ").to_owned() } else { String::new() };
        if all_day {
            stamp.push_str(crate::tr!("全天", "All day"));
        } else {
            stamp.push_str(&at.format("%H:%M").to_string());
        }
        let page = if matches!(focus, Focus::Event(..)) { CALENDAR_PAGE } else { TODO_PAGE };
        let plans = if all_day { &mut self.extras } else { &mut self.plans };
        plans.push(Plan { start, end, page, stamp, title: title.into(), focus: Some(focus) });
    }

    pub(super) fn next(&self, at: i64) -> Option<&Plan> {
        self.plans.iter().find(|p| p.upcoming(at))
    }

    fn ordered(&self, at: i64) -> impl Iterator<Item = &Plan> {
        self.plans
            .iter()
            .filter(move |p| p.upcoming(at))
            .chain(&self.extras)
            .chain(self.plans.iter().filter(move |p| !p.upcoming(at)))
    }

    fn count(&self) -> usize {
        self.plans.len() + self.extras.len()
    }

    fn colors(light: bool) -> (Color32, Color32, Color32) {
        if light {
            (Color32::from_rgb(43, 37, 54), Color32::from_rgb(147, 76, 21), Color32::from_rgb(19, 106, 146))
        } else {
            (theme::WHITE, SUN, theme::CYAN)
        }
    }

    pub(super) fn summary(&self, c: &Card, page: &mut Option<usize>, at: i64, light: bool) -> Option<(usize, Focus)> {
        let (fg, accent, task) = Self::colors(light);
        let count = self.count();
        let timed = self.next(at);
        let first = timed.or_else(|| self.extras.first());
        let hint = if let Some(p) = first {
            let stamp = if p.stamp.is_empty() { crate::tr!("待办", "Task") } else { p.stamp.as_str() };
            let prefix = if self.local_clock && timed.is_some() { crate::tr!("本机 ", "PC ") } else { "" };
            format!("{prefix}{stamp}  {}", p.title)
        } else if count > 0 {
            crate::tr!("查看安排", "View plans").into()
        } else if !self.key.1 && !self.key.2 {
            crate::tr!("日程和待办已关闭", "Calendar & tasks off").into()
        } else {
            crate::tr!("暂无定时安排", "No timed plans").into()
        };
        let badge = if count > 1 { crate::tr!("{count} 项", "{count}";) } else { String::new() };
        let badge_w = if count > 1 { c.text_w(&badge, 9.5, W::Semibold) + 19. } else { 0. };
        let text = c.fit(&hint, 10.5, W::Semibold, 156. - badge_w);
        let w = 22. + c.text_w(&text, 10.5, W::Semibold) + badge_w;
        let response = (count > 0).then(|| {
            c.hit(40., 122., w, 22., "island-agenda").on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(&hint)
        });
        let hover = response.as_ref().is_some_and(|r| r.hovered());
        c.fill(
            40.,
            122.,
            w,
            22.,
            11.,
            if light {
                Color32::from_white_alpha(if hover { 220 } else { 165 })
            } else {
                Color32::from_black_alpha(if hover { 165 } else { 100 })
            },
        );
        c.circle(49., 133., 2., if first.is_some_and(|p| p.page == TODO_PAGE) { task } else { accent });
        c.centered_text(56., 133., &text, 10.5, W::Semibold, fg, H::Left);
        if count > 1 {
            let edge = 40. + w;
            c.centered_text(edge - 15., 133., &badge, 9.5, W::Semibold, fg, H::Right);
            c.path(&[(edge - 10., 131.), (edge - 7.5, 133.5), (edge - 10., 136.)], 1.25, fg);
        }
        if response.is_some_and(|r| r.clicked()) {
            if count == 1 {
                return self.ordered(at).next()?.target();
            }
            *page = Some(0);
            c.ui.ctx().request_repaint();
        }
        None
    }

    pub(super) fn list(&self, c: &Card, active: &mut Option<usize>, at: i64, light: bool) -> Option<(usize, Focus)> {
        let (fg, accent, task) = Self::colors(light);
        let muted = paint::alpha(fg, 0.72);
        let count = self.count();
        let pages = count.div_ceil(ROWS).max(1);
        let page = active.unwrap_or(0).min(pages - 1);
        *active = Some(page);
        let paper = if light { Color32::from_rgb(255, 249, 238) } else { Color32::from_rgb(17, 23, 40) };
        c.fill(38., 36., 343., 208., 17., paint::alpha(paper, 0.94));
        c.stroke(38., 36., 343., 208., 17., 0.8, paint::alpha(fg, 0.12));
        let label = if self.demo {
            crate::tr!("演示安排", "Sample plans")
        } else if self.local_clock {
            crate::tr!("本机安排", "Local plans")
        } else {
            crate::tr!("全部安排", "All plans")
        };
        let clock = if self.demo {
            format!("{:02}:{:02}", self.hours[0].hour as i64 + (at - self.hours[0].at) / 3600, at / 60 % 60)
        } else {
            local_time(at).format("%H:%M").to_string()
        };
        c.centered_text(54., 55., &format!("{clock}  ·  {label}  {count}"), 11., W::Semibold, fg, H::Left);
        let back = c.hit(320., 41., 52., 26., "island-list-close").on_hover_cursor(egui::CursorIcon::PointingHand);
        c.fill(321., 44., 48., 21., 10.5, paint::alpha(fg, if back.hovered() { 0.19 } else { 0.09 }));
        c.centered_text(345., 55., crate::tr!("返回", "Back"), 10., W::Semibold, fg, H::Center);
        if back.clicked() {
            *active = None;
            c.ui.ctx().request_repaint();
        }
        if pages > 1 {
            c.centered_text(266., 55., &format!("{} / {pages}", page + 1), 10., W::Semibold, muted, H::Center);
            for (x, direction, next) in [(230., -1., page.saturating_sub(1)), (302., 1., (page + 1).min(pages - 1))] {
                let color = if next == page {
                    paint::alpha(fg, 0.24)
                } else {
                    let button = c
                        .hit(x - 12., 42., 24., 25., ("island-list-page", next))
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if button.clicked() {
                        *active = Some(next);
                        c.ui.ctx().request_repaint();
                    }
                    if button.hovered() {
                        c.circle(x, 55., 11., paint::alpha(fg, 0.12));
                    }
                    fg
                };
                c.path(&[(x - direction * 2., 51.), (x + direction * 2., 55.), (x - direction * 2., 59.)], 1.5, color);
            }
        }
        c.seg((53., 72.), (366., 72.), 0.75, paint::alpha(fg, 0.12));
        if count == 0 {
            c.centered_text(209.5, 150., crate::tr!("暂无安排", "No plans"), 12., W::Regular, muted, H::Center);
        }
        let mut target = None;
        for (i, plan) in self.ordered(at).skip(page * ROWS).take(ROWS).enumerate() {
            let y = 90. + i as f32 * 32.;
            let event = plan.page == CALENDAR_PAGE;
            let ongoing = plan.start <= at && plan.end.is_some_and(|end| end > at);
            let color = if event { accent } else { task };
            let hit = c
                .hit(46., y - 15., 327., 30., ("island-list-row", page, i, plan.start, &plan.title))
                .on_hover_text(&plan.title);
            if !self.demo {
                let hit = hit.on_hover_cursor(egui::CursorIcon::PointingHand);
                if hit.clicked() {
                    target = plan.target();
                }
                if hit.hovered() {
                    c.fill(46., y - 15., 327., 30., 9., paint::alpha(fg, 0.08));
                }
                c.path(&[(359., y - 3.), (362., y), (359., y + 3.)], 1.35, muted);
            }
            let kind = if ongoing {
                crate::tr!("进行中", "Live")
            } else if event {
                crate::tr!("日程", "Event")
            } else {
                crate::tr!("待办", "Task")
            };
            c.circle(56., y, 2.3, color);
            let stamp = if plan.stamp.is_empty() { crate::tr!("未定时", "Anytime") } else { plan.stamp.as_str() };
            c.centered_text(65., y, stamp, 10.5, W::Semibold, if ongoing { color } else { muted }, H::Left);
            let x = 130_f32.max(74. + c.text_w(stamp, 10.5, W::Semibold));
            c.centered_text(x, y, &c.fit(&plan.title, 12., W::Semibold, 298. - x), 12., W::Semibold, fg, H::Left);
            c.fill(303., y - 9., 45., 18., 9., paint::alpha(color, 0.13));
            c.centered_text(325.5, y, kind, 9.5, W::Semibold, color, H::Center);
        }
        target
    }
}
