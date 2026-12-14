use super::*;

#[test]
fn time_island_settings_follow_page_order_and_toggle_independently() {
    use crate::app::{TIME_ISLAND_PAGE, WEATHER_PAGE, PAGE_SETTINGS_TABS};
    use crate::extras::{SETTINGS_TAB_PAGES, SETTINGS_TAB_TIME_ISLAND};
    let _guard=ENV_LOCK.lock().unwrap_or_else(|e|e.into_inner());
    let mut h=H::new();
    h.app.settings_tab=SETTINGS_TAB_PAGES;
    h.app.set_page_visible(TIME_ISLAND_PAGE,true);
    h.app.set_page_visible(WEATHER_PAGE,false);
    let slot=h.app.settings.page_order.iter().position(|&p|p==TIME_ISLAND_PAGE).unwrap();
    h.app.settings.page_order[..=slot].rotate_right(1);
    h.app.open_settings();
    h.ctx.set_embed_viewports(false);
    for _ in 0..3 {draw_page_management(&mut h,vec![]);}
    let sidebar=|h:&H,label:&str|page_management_text_rects(h,label).find(|r|r.right()<180.0).unwrap();
    assert!(sidebar(&h,"时光岛").top()<sidebar(&h,"音乐").top());
    assert!(page_management_row_title(&h,"时光岛",true).top()<page_management_row_title(&h,"音乐",true).top());
    let switch=page_management_switch(&h,"时光岛",true).0.center();
    click_page_management(&mut h,switch);
    assert!(!h.app.module_on(TIME_ISLAND_PAGE));
    draw_page_management(&mut h,vec![]);
    let jump=page_management_text_rects(&h,"设置 ›").find(|r|(r.center().y-switch.y).abs()<10.0).unwrap();
    click_page_management(&mut h,jump.center());
    assert_eq!(h.app.settings_tab,SETTINGS_TAB_TIME_ISLAND);
    assert_eq!(PAGE_SETTINGS_TABS[TIME_ISLAND_PAGE],SETTINGS_TAB_TIME_ISLAND);
    for _ in 0..2 {draw_page_management(&mut h,vec![]);}
    let enable=page_management_text_rects(&h,"开启").next().unwrap();
    click_page_management(&mut h,enable.center());
    assert!(h.app.module_on(TIME_ISLAND_PAGE) && !h.app.module_on(WEATHER_PAGE));
    for _ in 0..2 {draw_page_management(&mut h,vec![]);}
    let open=page_management_text_rects(&h,"打开").next().unwrap();
    click_page_management(&mut h,open.center());
    assert_eq!(h.app.page(),TIME_ISLAND_PAGE);
    assert!(!h.app.settings_open);
}

#[test]
fn time_island_shortcut_can_change_or_hide_without_enabling_a_page() {
    use crate::app::{FOCUS_PAGE, MUSIC_PAGE, TIME_ISLAND_PAGE, TODO_PAGE};
    let _guard=ENV_LOCK.lock().unwrap_or_else(|e|e.into_inner());
    let mut h=H::new();
    h.app.settings_tab=crate::extras::SETTINGS_TAB_TIME_ISLAND;
    for page in [TIME_ISLAND_PAGE,MUSIC_PAGE,TODO_PAGE] {h.app.set_page_visible(page,true);}
    h.app.settings.time_island_shortcut=Some(FOCUS_PAGE);
    h.app.set_page_visible(FOCUS_PAGE,false);
    h.app.open_settings();
    h.ctx.set_embed_viewports(false);
    for (current,choice,expected) in [("专注（已关闭）","音乐",Some(MUSIC_PAGE)),("音乐","隐藏",None)] {
        for _ in 0..3 {draw_page_management(&mut h,vec![]);}
        let row=page_management_text_rects(&h,"快捷入口").next().unwrap();
        let button=page_management_text_rects(&h,current).find(|r|r.left()>row.right()).unwrap();
        click_page_management(&mut h,button.center());
        for _ in 0..2 {draw_page_management(&mut h,vec![]);}
        let option=|label:&str|page_management_text_rects(&h,label)
            .find(|r|r.left()>row.right() && r.center().y>row.bottom());
        for excluded in ["专注","待办","时光岛"] {assert!(option(excluded).is_none());}
        let target=option(choice).unwrap();
        click_page_management(&mut h,target.center());
        assert_eq!(h.app.settings.time_island_shortcut,expected);
        assert_eq!(crate::model::Settings::load().time_island_shortcut,expected);
        assert!(!h.app.module_on(FOCUS_PAGE));
    }
}

#[test]
fn disabled_module_settings_dismiss_existing_popups_and_allow_reenabling() {
    use crate::app::{CALENDAR_PAGE, MAIL_PAGE, PAGE_SETTINGS_TABS, QUOTA_PAGE, WEATHER_PAGE};
    let _g=ENV_LOCK.lock().unwrap_or_else(|e|e.into_inner());
    for page in [MAIL_PAGE,CALENDAR_PAGE,QUOTA_PAGE,WEATHER_PAGE] {
        let mut h=H::new();
        h.app.set_page_visible(page,false);
        h.app.settings_tab=PAGE_SETTINGS_TABS[page];
        h.app.open_settings();
        h.ctx.set_embed_viewports(false);
        match page {
            MAIL_PAGE=>h.app.mail.form.open=true,
            CALENDAR_PAGE=>h.app.calendar.form.open=true,
            QUOTA_PAGE=>h.app.quota.connect_open=true,
            WEATHER_PAGE=>h.app.weather_source.tutorial_open=true,
            _=>unreachable!(),
        }

        for _ in 0..3 {draw_page_management(&mut h,vec![]);}
        assert!(!h.app.mail.form.open && !h.app.calendar.form.open
            && !h.app.quota.connect_open && !h.app.weather_source.tutorial_open,
            "关闭的模块应收起旧设置弹窗：{page}");
        let enable=h.shapes.iter().find_map(|shape|match &shape.shape {
            egui::Shape::Text(text) if text.galley.text()=="开启" =>Some(text.visual_bounding_rect().center()),
            _=>None,
        }).expect("关闭的功能页应保留开启入口");
        for pressed in [true,false] {
            draw_page_management(&mut h,vec![egui::Event::PointerMoved(enable),egui::Event::PointerButton{
                pos:enable,button:egui::PointerButton::Primary,pressed,modifiers:Default::default(),
            }]);
        }
        assert!(h.app.module_on(page),"独立设置页应可重新启用模块：{page}");
        assert!(crate::model::Settings::load().visible_pages[page]);
    }
}
