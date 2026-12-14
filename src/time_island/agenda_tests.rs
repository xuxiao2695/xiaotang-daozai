use super::*;
use crate::model::TodoItem;
use chrono::TimeZone;

fn app(ctx: &egui::Context) -> App {
    let key = "DAOZAI_DATA_DIR";
    let old = std::env::var_os(key);
    let root = std::env::temp_dir().join(format!("daozai-time-agenda-{}", std::process::id()));
    std::env::set_var(key, &root);
    let app = App::new(ctx, crate::app::Options { fetch_lyrics: false, pet_idle: 1e9 });
    if let Some(old) = old {
        std::env::set_var(key, old);
    } else {
        std::env::remove_var(key);
    }
    app
}

#[test]
fn time_island_agenda_merges_overlaps_all_day_and_unscheduled_tasks() {
    let _guard = crate::ui_tests::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = app(&egui::Context::default());
    let day = Local.with_ymd_and_hms(2026, 10, 28, 0, 0, 0).single().unwrap().timestamp();
    let now = day + 9 * 3600;
    let event = |title: &str, hour: i64, end: Option<i64>| crate::mail::Meeting {
        title: title.into(),
        uid: title.into(),
        start: day + hour * 3600,
        end: end.map(|t| day + t * 3600),
        at: String::new(),
        all_day: hour == 0,
    };
    app.calendar.events = vec![
        event("展览", 0, None),
        event("已结束", 8, Some(9)),
        event("直播", 8, Some(11)),
        event("选片", 10, Some(11)),
        event("选片", 10, Some(11)),
    ];
    let due = Some("2026-10-28 10:00".to_owned());
    app.todos.items = vec![
        TodoItem::new("整理素材"),
        TodoItem { due, ..TodoItem::new("导出") },
        TodoItem { done_on: Some("2026-10-27".into()), ..TodoItem::new("已完成") },
        TodoItem { due: Some("2026-10-29 08:00".into()), ..TodoItem::new("取票") },
    ];
    let agenda = app.island_agenda((now, true, true, None), 0., &[]);
    let at = now + 3600;
    let labels = agenda.ordered(at).map(|p| p.title.as_str()).collect::<Vec<_>>();
    assert_eq!(labels, ["直播", "选片", "导出", "取票", "展览", "整理素材"]);
    assert_eq!(agenda.next(at + 3600).unwrap().title, "取票");
    assert_eq!(agenda.pending, 3);
    let (page, focus) = agenda.plans[1].target().unwrap();
    app.open_island_plan(page, focus);
    assert_eq!(app.page(), CALENDAR_PAGE);
    assert!(app.calendar.view.scroll_to_focus);
    assert_eq!(app.calendar.view.focus.as_deref(), Some(format!("选片|{at}").as_str()));
    let (page, focus) = agenda.plans[2].target().unwrap();
    app.open_island_plan(page, focus);
    assert_eq!(app.page(), TODO_PAGE);
    assert_eq!(app.todo_first, 1);
    assert_eq!(app.island_agenda((now, false, false, None), 0., &[]).count(), 0);
}

#[test]
fn time_island_agenda_demo_paginates_returns_and_cannot_open_real_sources() {
    let _guard = crate::ui_tests::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ctx = egui::Context::default();
    let mut app = app(&ctx);
    app.todos.items.push(TodoItem::new("仅在本机"));
    app.time_island.demo = true;
    let agenda = app.island_agenda((0, true, true, None), 0., &[]);
    let at = 3 * 3600;
    assert!(agenda.count() > ROWS && agenda.ordered(at).all(|p| p.title != "仅在本机" && p.target().is_none()));
    assert_eq!(agenda.plans.iter().filter(|p| p.start == at).count(), 2);
    assert_eq!(agenda.hours[4].code, Some(80));

    let mut active = None;
    let mut click = |x, y| {
        let pos = egui::pos2(x, y);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        for events in [vec![], vec![egui::Event::PointerMoved(pos)], vec![button(true)], vec![button(false)]] {
            let _ = ctx.run(egui::RawInput { events, focused: true, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                    let c = Card::new(ui, egui::Pos2::ZERO, ui.max_rect());
                    let target = if active.is_some() {
                        agenda.list(&c, &mut active, at, false)
                    } else {
                        agenda.summary(&c, &mut active, at, false)
                    };
                    assert!(target.is_none());
                });
            });
        }
        active
    };
    assert_eq!(click(75., 133.), Some(0));
    assert_eq!(click(138., 90.), Some(0));
    assert_eq!(click(302., 55.), Some(1));
    assert_eq!(click(230., 55.), Some(0));
    assert_eq!(click(345., 55.), None);
}
