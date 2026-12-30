//! Keywords through `update`: the panel, the sheet, the clipboard, and the filter, with
//! sidecar writes carried out by the real writer.

use std::collections::BTreeSet;

use crema_core::KeywordPath;
use crema_io::xmp::KeywordChange;

use super::*;
use crate::keymap::Scope;

fn path(text: &str) -> KeywordPath {
    KeywordPath::parse(text).unwrap()
}

fn set(texts: &[&str]) -> BTreeSet<KeywordPath> {
    texts.iter().map(|t| path(t)).collect()
}

fn shown<'a>(keywords: impl IntoIterator<Item = &'a KeywordPath>) -> Vec<String> {
    keywords.into_iter().map(ToString::to_string).collect()
}

fn keywords_of(h: &Harness, name: &str) -> Vec<String> {
    shown(&h.meta(name).keywords)
}

/// The keywords in `name`'s sidecar, as another app would read them.
fn on_disk(h: &Harness, name: &str) -> Vec<String> {
    let asset = h.app.library.asset(h.id(name)).unwrap();
    shown(&xmp::read(asset).unwrap().keywords)
}

/// Leaves exactly `keywords` in `name`'s sidecar, as another app would.
fn tag_on_disk(dir: &TempDir, name: &str, keywords: &[&str]) {
    let asset = crate::testing::asset_at(&dir.path().join(name));
    let mut before = xmp::read(&asset).unwrap().keywords;
    let add = set(keywords);
    before.retain(|keyword| !add.contains(keyword));
    xmp::write(
        &asset,
        &SidecarChange {
            keywords: KeywordChange {
                add,
                remove: before,
            },
            ..SidecarChange::default()
        },
    )
    .unwrap();
}

fn type_keyword(h: &mut Harness, text: &str) {
    h.send(Message::Keyword(KeywordEdit::Type(text.into())));
}

fn submit(h: &mut Harness, text: &str) {
    type_keyword(h, text);
    h.send(Message::Keyword(KeywordEdit::Submit));
}

fn suggestions(h: &Harness) -> Vec<String> {
    h.app
        .keyword_suggestions()
        .into_iter()
        .map(ToString::to_string)
        .collect()
}

/// Each keyword write as `(asset, added, removed)`.
fn keyword_writes(h: &Harness) -> Vec<(String, Vec<String>, Vec<String>)> {
    h.writes
        .iter()
        .map(|effect| match effect {
            Effect::Write { id, change, .. } => {
                assert!(!change.keywords.is_empty(), "a keyword write");
                (
                    name(&h.app, *id),
                    shown(&change.keywords.add),
                    shown(&change.keywords.remove),
                )
            }
            other => panic!("not a write: {other:?}"),
        })
        .collect()
}

/// A folder of the fixtures where three already have keywords on disk.
fn tagged() -> Harness {
    let dir = TempDir::new("app-keywords");
    dir.copy_all();
    tag_on_disk(&dir, "DSC00294.ARW", &["Animals > Dog", "Beach"]);
    tag_on_disk(&dir, "IMG_4002.JPG", &["Animals > Cat", "Beach", "Sunset"]);
    tag_on_disk(&dir, "IMG_4103.DNG", &["Dog"]);
    Harness::open(dir)
}

/// Selects these grid indices, the first one focused.
fn select(h: &mut Harness, indices: &[usize]) {
    h.click(indices[0], Mods::NONE);
    for &i in &indices[1..] {
        h.click(i, Mods::COMMAND);
    }
    h.app.selection.refocus(h.app.library.shown()[indices[0]]);
}

fn knows(h: &Harness, keyword: &str) -> bool {
    h.app.library.keywords().any(|k| *k == path(keyword))
}

#[test]
fn a_scan_reads_keywords_and_the_library_knows_them_all() {
    let h = tagged();
    assert_eq!(keywords_of(&h, "DSC00294.ARW"), ["Animals > Dog", "Beach"]);
    assert!(h.meta("IMG_3324.HEIC").keywords.is_empty());
    assert_eq!(
        shown(h.app.library.keywords()),
        ["Animals > Cat", "Animals > Dog", "Beach", "Dog", "Sunset"]
    );
}

#[test]
fn enter_in_the_add_field_adds_to_the_whole_selection_and_writes_it() {
    let mut h = Harness::fixtures();
    select(&mut h, &[2, 3, 4]);
    h.key("Enter");
    assert_eq!(h.viewing().as_deref(), Some("IMG_4002.JPG"));
    h.send(Message::Panel(Panel::Keywords));
    assert_eq!(
        h.app.keyword_targets().len(),
        3,
        "the viewer acts on the selection"
    );

    submit(&mut h, "  Animals | Dog ");
    assert_eq!(h.app.keyword_entry(), "", "the field empties");
    for name in ["IMG_4002.JPG", "IMG_4095.DNG", "IMG_4103.DNG"] {
        assert_eq!(keywords_of(&h, name), ["Animals > Dog"], "{name}");
    }
    assert!(h.meta("DSC00294.ARW").keywords.is_empty());
    assert_eq!(
        keyword_writes(&h),
        [
            (
                "IMG_4002.JPG".to_string(),
                vec!["Animals > Dog".to_string()],
                Vec::new()
            ),
            (
                "IMG_4095.DNG".into(),
                vec!["Animals > Dog".into()],
                Vec::new()
            ),
            (
                "IMG_4103.DNG".into(),
                vec!["Animals > Dog".into()],
                Vec::new()
            ),
        ],
        "each write adds the keyword and removes nothing"
    );
    assert_eq!(h.app.writes_pending(), 3);
    h.flush_writes();
    assert_eq!(h.app.writes_pending(), 0);
    for name in ["IMG_4002.JPG", "IMG_4095.DNG", "IMG_4103.DNG"] {
        assert_eq!(on_disk(&h, name), ["Animals > Dog"], "{name}");
    }

    submit(&mut h, "Beach");
    submit(&mut h, "Beach");
    assert_eq!(
        h.writes.len(),
        3,
        "adding a keyword every target has writes nothing"
    );
    assert_eq!(keywords_of(&h, "IMG_4095.DNG"), ["Animals > Dog", "Beach"]);
}

#[test]
fn text_that_cannot_be_a_keyword_adds_nothing() {
    let mut h = Harness::fixtures();
    select(&mut h, &[2]);
    for text in ["", "   ", "Smith, John", "a;b", "Animals >", "> Dog"] {
        submit(&mut h, text);
        assert_eq!(h.app.keyword_entry(), text, "{text:?} stays to be fixed");
    }
    assert!(h.writes.is_empty());
    assert!(h.meta("IMG_4002.JPG").keywords.is_empty());
}

#[test]
fn cmd_k_shows_the_keywords_panel_and_focuses_its_field() {
    let mut h = Harness::fixtures();
    h.click(2, Mods::NONE);
    h.key("cmd+k");
    assert!(h.focuses.is_empty(), "the grid has no panel");
    h.key("Enter");
    assert_eq!(h.viewer().panel, Panel::Edit);
    h.key("cmd+k");
    assert_eq!(h.viewer().panel, Panel::Keywords);
    assert_eq!(h.focuses, [KEYWORD_FIELD]);
    h.key("i");
    assert_eq!(h.viewer().panel, Panel::Info);
    h.key("i");
    assert_eq!(h.viewer().panel, Panel::Edit);

    h.view("IMG_4002.JPG");
    h.key("c");
    assert_eq!(h.app.scope(), Scope::Crop);
    h.key("cmd+k");
    assert_eq!(h.focuses.len(), 1, "the crop tool keeps the keyboard");
}

#[test]
fn a_focused_text_field_swallows_every_keyword_key() {
    let mut h = tagged();
    select(&mut h, &[0, 2]);
    h.key("alt+cmd+c");
    h.send(Message::TextFocus(true));
    for chord in [
        "3",
        "p",
        "k",
        "cmd+shift+k",
        "alt+cmd+v",
        "alt+cmd+c",
        "Backspace",
    ] {
        h.key(chord);
    }
    assert_eq!(h.app.dialog, None);
    assert!(h.writes.is_empty());
    assert_eq!(h.meta("DSC00294.ARW").rating, Rating::UNRATED);
    assert!(h.app.compare().is_none());
    type_keyword(&mut h, "Sun");
    assert_eq!(h.app.keyword_entry(), "Sun", "the field gets the text");

    h.send(Message::TextFocus(false));
    h.key("alt+cmd+v");
    assert_eq!(h.writes.len(), 1, "IMG_4002.JPG gains Animals > Dog");
    h.key("cmd+shift+k");
    assert!(h.app.keyword_sheet().is_some());
}

#[test]
fn removing_a_keyword_removes_it_from_every_target() {
    let mut h = tagged();
    select(&mut h, &[0, 2, 4]);
    h.send(Message::Keyword(KeywordEdit::Remove(path("Beach"))));
    assert_eq!(keywords_of(&h, "DSC00294.ARW"), ["Animals > Dog"]);
    assert_eq!(keywords_of(&h, "IMG_4002.JPG"), ["Animals > Cat", "Sunset"]);
    assert_eq!(keywords_of(&h, "IMG_4103.DNG"), ["Dog"]);
    assert_eq!(
        keyword_writes(&h).len(),
        2,
        "IMG_4103.DNG had no Beach to remove"
    );
    assert!(!knows(&h, "Beach"), "no asset has it any more");
    h.flush_writes();
    assert_eq!(on_disk(&h, "IMG_4002.JPG"), ["Animals > Cat", "Sunset"]);
}

#[test]
fn completions_come_from_the_whole_library_by_level_prefix_ignoring_case() {
    let mut h = tagged();
    select(&mut h, &[1]);
    assert!(suggestions(&h).is_empty(), "nothing typed, nothing offered");
    type_keyword(&mut h, "an");
    assert_eq!(suggestions(&h), ["Animals > Cat", "Animals > Dog"]);
    type_keyword(&mut h, "DO");
    assert_eq!(suggestions(&h), ["Animals > Dog", "Dog"]);
    type_keyword(&mut h, "animals|c");
    assert_eq!(suggestions(&h), ["Animals > Cat"]);
    type_keyword(&mut h, "animals >");
    assert_eq!(suggestions(&h), ["Animals > Cat", "Animals > Dog"]);
    type_keyword(&mut h, "nimals");
    assert!(
        suggestions(&h).is_empty(),
        "the start of a level, not the middle"
    );

    select(&mut h, &[0]);
    type_keyword(&mut h, "an");
    assert_eq!(
        suggestions(&h),
        ["Animals > Cat"],
        "a keyword the target has is not offered"
    );

    h.send(Message::Keyword(KeywordEdit::Add(path("Animals > Cat"))));
    assert_eq!(
        keywords_of(&h, "DSC00294.ARW"),
        ["Animals > Cat", "Animals > Dog", "Beach"]
    );
    assert_eq!(
        h.app.keyword_entry(),
        "",
        "picking a completion empties the field"
    );
}

#[test]
fn completions_stop_at_a_screenful() {
    let dir = TempDir::new("app-many-keywords");
    dir.copy("IMG_4002.JPG");
    dir.copy("IMG_4095.DNG");
    let many: Vec<String> = (0..12).map(|i| format!("Place {i:02}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    tag_on_disk(&dir, "IMG_4002.JPG", &many);
    let mut h = Harness::open(dir);
    h.click(1, Mods::NONE);
    type_keyword(&mut h, "pl");
    assert_eq!(
        suggestions(&h),
        many[..super::super::keywording::SUGGESTIONS]
    );
}

#[test]
fn a_keyword_typed_in_another_case_takes_the_library_spelling() {
    let mut h = tagged();
    select(&mut h, &[1]);
    submit(&mut h, "animals > DOG");
    assert_eq!(keywords_of(&h, "IMG_3324.HEIC"), ["Animals > Dog"]);
    submit(&mut h, "beach > dog");
    assert_eq!(
        keywords_of(&h, "IMG_3324.HEIC"),
        ["Animals > Dog", "Beach > Dog"],
        "a new path takes each level's known spelling"
    );
}

#[test]
fn the_sheet_counts_keywords_across_the_selection_and_adds_or_removes_for_all() {
    let mut h = tagged();
    select(&mut h, &[0, 1, 2]);
    h.key("cmd+shift+k");
    assert_eq!(h.app.scope(), Scope::Dialog);
    assert_eq!(h.focuses, [KEYWORD_FIELD], "the Add field takes the cursor");
    let sheet = h.app.keyword_sheet().unwrap();
    assert_eq!(sheet.ids.len(), 3);
    assert_eq!(
        shown(sheet.listed.all()),
        ["Animals > Cat", "Animals > Dog", "Beach", "Sunset"],
        "Dog belongs to an unselected asset"
    );

    h.send(Message::Keyword(KeywordEdit::Add(path("Beach"))));
    assert_eq!(
        keyword_writes(&h),
        [(
            "IMG_3324.HEIC".to_string(),
            vec!["Beach".to_string()],
            Vec::new()
        )]
    );
    h.flush_writes();
    h.send(Message::Keyword(KeywordEdit::Remove(path("Animals > Dog"))));
    assert_eq!(keywords_of(&h, "DSC00294.ARW"), ["Beach"]);
    assert_eq!(
        keyword_writes(&h).last().unwrap(),
        &(
            "DSC00294.ARW".to_string(),
            Vec::new(),
            vec!["Animals > Dog".to_string()]
        ),
        "a removal writes only the removal"
    );
    assert!(
        h.app
            .keyword_sheet()
            .unwrap()
            .listed
            .all()
            .contains(&path("Animals > Dog")),
        "a row emptied stays to be added back"
    );
    submit(&mut h, "Trip > Rome");
    for name in ["DSC00294.ARW", "IMG_3324.HEIC", "IMG_4002.JPG"] {
        assert!(
            h.meta(name).keywords.contains(&path("Trip > Rome")),
            "{name}"
        );
    }
    assert!(
        h.app
            .keyword_sheet()
            .unwrap()
            .listed
            .all()
            .contains(&path("Trip > Rome"))
    );
    assert!(
        h.meta("IMG_4095.DNG").keywords.is_empty(),
        "outside the sheet"
    );

    h.send(Message::TextFocus(false));
    h.key("Enter");
    assert_eq!(h.app.dialog, None, "Done keeps the changes");
    h.flush_writes();
    assert_eq!(on_disk(&h, "DSC00294.ARW"), ["Beach", "Trip > Rome"]);
    assert_eq!(on_disk(&h, "IMG_3324.HEIC"), ["Beach", "Trip > Rome"]);
}

#[test]
fn cancelling_the_sheet_puts_every_keyword_back() {
    let mut h = tagged();
    select(&mut h, &[0, 2]);
    h.send(Message::Action(Action::EditKeywords));
    h.send(Message::Keyword(KeywordEdit::Remove(path("Beach"))));
    submit(&mut h, "Rome");
    h.send(Message::Keyword(KeywordEdit::Add(path("Sunset"))));
    h.flush_writes();
    assert_eq!(
        on_disk(&h, "DSC00294.ARW"),
        ["Animals > Dog", "Rome", "Sunset"]
    );

    h.key("Escape");
    assert_eq!(h.app.dialog, None);
    assert_eq!(keywords_of(&h, "DSC00294.ARW"), ["Animals > Dog", "Beach"]);
    assert_eq!(
        keywords_of(&h, "IMG_4002.JPG"),
        ["Animals > Cat", "Beach", "Sunset"]
    );
    h.flush_writes();
    assert_eq!(on_disk(&h, "DSC00294.ARW"), ["Animals > Dog", "Beach"]);
    assert_eq!(
        on_disk(&h, "IMG_4002.JPG"),
        ["Animals > Cat", "Beach", "Sunset"]
    );
    assert!(!knows(&h, "Rome"));
}

#[test]
fn the_sheet_needs_a_selection_and_keeps_other_sheets_out() {
    let mut h = tagged();
    h.key("cmd+shift+k");
    assert_eq!(h.app.dialog, None, "nothing selected");
    select(&mut h, &[0]);
    h.key("cmd+e");
    h.send(Message::Action(Action::EditKeywords));
    assert!(h.app.export_sheet().is_some(), "one sheet at a time");
}

#[test]
fn copy_and_paste_add_the_focused_keywords_to_the_selection() {
    let mut h = tagged();
    h.key("alt+cmd+v");
    assert!(h.writes.is_empty(), "nothing copied yet");
    select(&mut h, &[2]);
    h.key("alt+cmd+c");
    select(&mut h, &[0, 1]);
    h.key("alt+cmd+v");
    assert_eq!(
        keywords_of(&h, "DSC00294.ARW"),
        ["Animals > Cat", "Animals > Dog", "Beach", "Sunset"],
        "pasting keeps what the target had"
    );
    assert_eq!(
        keywords_of(&h, "IMG_3324.HEIC"),
        ["Animals > Cat", "Beach", "Sunset"]
    );
    h.flush_writes();
    assert_eq!(
        on_disk(&h, "IMG_3324.HEIC"),
        ["Animals > Cat", "Beach", "Sunset"]
    );

    h.key("Enter");
    h.key("alt+cmd+v");
    assert!(h.writes.is_empty(), "already there");
}

#[test]
fn the_keyword_filter_combines_with_rating_flag_and_name() {
    let mut h = tagged();
    h.send(Message::Keyword(KeywordEdit::Filter(path("Beach"))));
    assert_eq!(h.names(), ["DSC00294.ARW", "IMG_4002.JPG"]);
    assert_eq!(
        h.saved.last().unwrap().last_query.keywords,
        set(&["Beach"]),
        "the filter is saved"
    );
    h.send(Message::Keyword(KeywordEdit::Filter(path("Animals"))));
    assert_eq!(
        h.names(),
        ["DSC00294.ARW", "IMG_4002.JPG"],
        "Animals keeps every keyword below it"
    );
    h.send(Message::Keyword(KeywordEdit::Unfilter(path("Animals"))));
    h.send(Message::Keyword(KeywordEdit::Filter(path("Animals > Dog"))));
    assert_eq!(h.names(), ["DSC00294.ARW"]);
    h.send(Message::Keyword(KeywordEdit::Filter(path("Dog"))));
    assert!(h.names().is_empty(), "every keyword must match");
    h.send(Message::Keyword(KeywordEdit::Unfilter(path("Dog"))));

    h.send(Message::Keyword(KeywordEdit::Unfilter(path(
        "Animals > Dog",
    ))));
    h.click(0, Mods::NONE);
    h.key("4");
    h.send(Message::FilterRating(RuleRating::AtLeast(
        Rating::new(3).unwrap(),
    )));
    assert_eq!(h.names(), ["DSC00294.ARW"]);
    h.send(Message::FilterRating(RuleRating::Any));
    h.send(Message::Search("img".into()));
    assert_eq!(h.names(), ["IMG_4002.JPG"]);

    h.send(Message::ClearFilter);
    h.send(Message::Search(String::new()));
    assert_eq!(h.names(), FIXTURES);
    assert!(h.app.config.last_query.keywords.is_empty());
}

#[test]
fn a_filtered_grid_drops_an_asset_whose_keyword_is_removed() {
    let mut h = tagged();
    h.send(Message::Keyword(KeywordEdit::Filter(path("Beach"))));
    h.click(0, Mods::NONE);
    h.send(Message::Keyword(KeywordEdit::Remove(path("Beach"))));
    assert_eq!(h.names(), ["IMG_4002.JPG"]);
    assert_eq!(h.focused().as_deref(), Some("IMG_4002.JPG"));
}

#[test]
fn keywords_another_app_writes_are_read_when_the_window_regains_focus() {
    let mut h = tagged();
    h.click(1, Mods::NONE);
    submit(&mut h, "Mine");
    tag_on_disk(&h.dir, "IMG_3324.HEIC", &["Theirs"]);
    tag_on_disk(&h.dir, "IMG_4095.DNG", &["Elsewhere > Added"]);
    tag_on_disk(&h.dir, "DSC00294.ARW", &[]);

    h.send(Message::WindowFocused);
    assert_eq!(keywords_of(&h, "IMG_4095.DNG"), ["Elsewhere > Added"]);
    assert!(h.meta("DSC00294.ARW").keywords.is_empty());
    assert_eq!(
        keywords_of(&h, "IMG_3324.HEIC"),
        ["Mine"],
        "an asset with a write in flight keeps the app's keywords"
    );
    assert!(knows(&h, "Elsewhere > Added"));
    h.flush_writes();
    assert_eq!(keywords_of(&h, "IMG_3324.HEIC"), ["Mine", "Theirs"]);
    assert_eq!(on_disk(&h, "IMG_3324.HEIC"), ["Mine", "Theirs"]);
    type_keyword(&mut h, "added");
    assert_eq!(suggestions(&h), ["Elsewhere > Added"]);
}

#[test]
fn compare_tags_only_the_focused_side() {
    let mut h = tagged();
    select(&mut h, &[1, 3]);
    h.key("k");
    let focused = h.app.current_asset().unwrap();
    assert_eq!(h.app.keyword_targets(), [focused]);
    submit(&mut h, "Chosen");
    assert_eq!(keyword_writes(&h).len(), 1);
    assert_eq!(
        shown(&h.app.library.meta(focused).unwrap().keywords),
        ["Chosen"]
    );
}

#[test]
fn a_keyword_write_preserves_everything_beyond_keyword_bags_and_source_ownership() {
    let mut h = Harness::fixtures();
    let before = fs::read_to_string(h.path("DSC00294.xmp")).unwrap();
    h.click(0, Mods::NONE);
    submit(&mut h, "Animals > Dog");
    h.flush_writes();
    let after = fs::read_to_string(h.path("DSC00294.xmp")).unwrap();
    let start = after.find("\n   <dc:subject>").expect("dc:subject written");
    let close = "</lr:hierarchicalSubject>";
    let end = after.find(close).unwrap() + close.len();
    let declaration = "\n   xmlns:lr=\"http://ns.adobe.com/lightroom/1.0/\"";
    let at = after.find(declaration).expect("lr: declared");
    assert!(at < start);
    let mut stripped = after.clone();
    stripped.replace_range(start..end, "");
    stripped.replace_range(at..at + declaration.len(), "");
    assert_eq!(
        strip_attributes(
            &stripped,
            &["xmlns:crema", "crema:Version", "crema:SourceFile"]
        ),
        before,
        "everything else is byte for byte the same"
    );
}

#[test]
fn escape_in_the_focused_add_field_cancels_the_sheet() {
    let mut h = tagged();
    select(&mut h, &[0, 2]);
    h.key("cmd+shift+k");
    h.send(Message::TextFocus(true));
    submit(&mut h, "Temp");
    assert!(h.meta("DSC00294.ARW").keywords.contains(&path("Temp")));
    h.key("Escape");
    assert_eq!(
        h.app.dialog, None,
        "Escape closes the sheet with the field focused"
    );
    assert_eq!(keywords_of(&h, "DSC00294.ARW"), ["Animals > Dog", "Beach"]);
    assert_eq!(
        keywords_of(&h, "IMG_4002.JPG"),
        ["Animals > Cat", "Beach", "Sunset"],
        "and puts every keyword back, as Cancel"
    );
}

#[test]
fn enter_in_an_empty_add_field_is_done() {
    let mut h = tagged();
    select(&mut h, &[0]);
    h.key("cmd+shift+k");
    h.send(Message::TextFocus(true));
    submit(&mut h, "Temp");
    assert!(h.app.keyword_sheet().is_some(), "Enter with text adds it");
    h.send(Message::Keyword(KeywordEdit::Submit));
    assert_eq!(h.app.dialog, None, "Enter with nothing typed is Done");
    assert_eq!(
        keywords_of(&h, "DSC00294.ARW"),
        ["Animals > Dog", "Beach", "Temp"]
    );
}

#[test]
fn escape_in_a_focused_field_outside_a_sheet_only_lets_go_of_the_field() {
    let mut h = tagged();
    h.view("DSC00294.ARW");
    h.send(Message::TextFocus(true));
    h.key("Escape");
    assert!(h.app.viewer().is_some(), "the viewer stays open");
}

#[test]
fn the_sheet_blocks_the_grid_and_filter_bar_behind_it() {
    let mut h = tagged();
    select(&mut h, &[0]);
    h.key("cmd+shift+k");
    let before = (h.selected(), h.app.config().last_query.clone());
    h.click(2, Mods::NONE);
    h.send(Message::CellOpened(h.app.library.shown()[2]));
    h.send(Message::FilterRating(RuleRating::AtLeast(Rating::MAX)));
    h.send(Message::Search("IMG".into()));
    h.send(Message::Keyword(KeywordEdit::Filter(path("Beach"))));
    h.key("alt+cmd+v");
    assert_eq!((h.selected(), h.app.config().last_query.clone()), before);
    assert_eq!(h.viewing(), None);
    assert!(h.app.keyword_sheet().is_some());
    assert!(h.writes.is_empty(), "nothing pasted under the sheet");
}

#[test]
fn filtering_by_multiple_keywords_changes_only_the_grid_when_applied() {
    let mut h = tagged();
    h.key("cmd+a");
    let original = h.names();
    let before = fs::read(h.path("DSC00294.xmp")).unwrap();
    h.send(Message::Keyword(KeywordEdit::ChooseFilter));
    h.send(Message::Keyword(KeywordEdit::Find("animals|DO".into())));
    let Some(Dialog::FilterKeywords(filter)) = &h.app.dialog else {
        panic!()
    };
    assert_eq!(shown(filter.list.rows()), ["Animals > Dog"]);
    for name in ["Animals > Dog", "Beach"] {
        h.send(Message::Keyword(KeywordEdit::ToggleFilter(path(name))));
    }
    assert_eq!(h.names(), original);
    h.send(Message::Action(Action::Confirm));
    assert_eq!(h.names(), ["DSC00294.ARW"]);
    assert_eq!(
        h.app.config.last_query.keywords,
        set(&["Animals > Dog", "Beach"])
    );
    h.send(Message::Keyword(KeywordEdit::ChooseFilter));
    h.send(Message::Keyword(KeywordEdit::ToggleFilter(path(
        "Animals > Dog",
    ))));
    h.key("Escape");
    assert_eq!(h.names(), ["DSC00294.ARW"]);
    h.send(Message::Keyword(KeywordEdit::ChooseFilter));
    h.send(Message::Keyword(KeywordEdit::ToggleFilter(path(
        "Animals > Dog",
    ))));
    h.send(Message::Action(Action::Confirm));
    assert_eq!(h.names(), ["DSC00294.ARW", "IMG_4002.JPG"]);
    assert!(h.writes.is_empty());
    assert_eq!(fs::read(h.path("DSC00294.xmp")).unwrap(), before);
}

#[test]
fn paging_and_searching_a_large_keyword_sheet_never_edits_a_photo() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    let keywords: Vec<_> = (0..31).map(|i| format!("Places > Café {i:02}")).collect();
    tag_on_disk(
        &h.dir,
        "a.jpg",
        &keywords.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    h.rescan();
    h.key("cmd+a");
    h.key("cmd+shift+k");
    let first = shown(h.app.keyword_sheet().unwrap().listed.rows());
    assert!(!first.is_empty() && first.len() < 31);
    let mut all = first;
    while h.app.keyword_sheet().unwrap().listed.has_next() {
        h.send(Message::Keyword(KeywordEdit::NextPage));
        all.extend(shown(h.app.keyword_sheet().unwrap().listed.rows()));
    }
    assert_eq!(all, keywords);
    h.send(Message::Keyword(KeywordEdit::PreviousPage));
    h.send(Message::Keyword(KeywordEdit::Find("CAFÉ 17".into())));
    assert_eq!(
        shown(h.app.keyword_sheet().unwrap().listed.rows()),
        ["Places > Café 17"]
    );
    h.send(Message::Keyword(KeywordEdit::Find("missing".into())));
    assert_eq!(h.app.keyword_sheet().unwrap().listed.rows().len(), 0);
    h.key("Escape");
    assert!(h.writes.is_empty());
    assert_eq!(on_disk(&h, "a.jpg"), keywords);
    assert!(!h.path("b.jpg.xmp").exists());
}

#[test]
fn reopening_keyword_filters_puts_checked_words_first_and_clear_keeps_the_name_search() {
    let mut h = tagged();
    h.send(Message::Search("IMG".into()));
    h.send(Message::Keyword(KeywordEdit::Filter(path("Sunset"))));
    let original = h.names();
    assert_eq!(original, ["IMG_4002.JPG"]);
    let mut screen = screen::Screen::new(h.app);
    screen.click("Keywords (1)");
    let mut app = screen.into_app();
    let Some(Dialog::FilterKeywords(filter)) = &app.dialog else {
        panic!()
    };
    assert_eq!(filter.list.rows().next(), Some(&path("Sunset")));
    app.update(Message::Keyword(KeywordEdit::ClearKeywords));
    let mut screen = screen::Screen::new(app);
    screen.click("Apply");
    let app = screen.into_app();
    assert_eq!(app.config.last_query.name_contains, "IMG");
    assert!(app.config.last_query.keywords.is_empty());
    assert_eq!(app.library.shown().len(), 4);
}

#[test]
fn undo_restores_each_photos_own_keywords_as_one_step_even_when_the_filter_hides_it() {
    let mut h = tagged();
    select(&mut h, &[0, 2]);
    h.key("4");
    h.send(Message::Keyword(KeywordEdit::Filter(path("Beach"))));
    h.send(Message::Action(Action::EditKeywords));
    h.send(Message::Keyword(KeywordEdit::Remove(path("Beach"))));
    submit(&mut h, "Sunset");
    submit(&mut h, "Places > Rome");
    h.key("Enter");
    assert!(h.names().is_empty());
    h.flush_writes();
    assert_eq!(
        on_disk(&h, "DSC00294.ARW"),
        ["Animals > Dog", "Places > Rome", "Sunset"]
    );
    h.key("cmd+z");
    h.flush_writes();
    assert_eq!(h.names(), ["DSC00294.ARW", "IMG_4002.JPG"]);
    assert_eq!(on_disk(&h, "DSC00294.ARW"), ["Animals > Dog", "Beach"]);
    assert_eq!(
        on_disk(&h, "IMG_4002.JPG"),
        ["Animals > Cat", "Beach", "Sunset"]
    );
    assert_eq!(h.meta("DSC00294.ARW").rating.stars(), 4);
    h.key("cmd+z");
    h.flush_writes();
    assert_eq!(h.meta("DSC00294.ARW").rating.stars(), 0);
}

#[test]
fn cancelling_a_batch_leaves_an_external_change_on_a_photo_already_tagged_alone() {
    let mut h = tagged();
    select(&mut h, &[0, 1]);
    h.send(Message::Action(Action::EditKeywords));
    submit(&mut h, "Beach");
    h.flush_writes();
    tag_on_disk(&h.dir, "DSC00294.ARW", &["Elsewhere"]);
    h.send(Message::WindowFocused);
    assert_eq!(keywords_of(&h, "DSC00294.ARW"), ["Elsewhere"]);
    h.key("Escape");
    h.flush_writes();
    assert_eq!(on_disk(&h, "DSC00294.ARW"), ["Elsewhere"]);
    assert!(on_disk(&h, "IMG_3324.HEIC").is_empty());
    assert!(h.app.changes.is_empty());
}

#[test]
fn undoing_pasted_keywords_leaves_other_apps_changes_and_preexisting_words_on_disk() {
    let mut h = tagged();
    select(&mut h, &[2]);
    h.key("alt+cmd+c");
    select(&mut h, &[0, 1]);
    h.key("alt+cmd+v");
    h.flush_writes();
    tag_on_disk(
        &h.dir,
        "DSC00294.ARW",
        &["Elsewhere", "Animals > Dog", "Beach", "Sunset"],
    );
    h.send(Message::WindowFocused);
    h.key("cmd+z");
    h.flush_writes();
    assert_eq!(
        on_disk(&h, "DSC00294.ARW"),
        ["Animals > Dog", "Beach", "Elsewhere"]
    );
    assert!(on_disk(&h, "IMG_3324.HEIC").is_empty());
    assert_eq!(
        on_disk(&h, "IMG_4002.JPG"),
        ["Animals > Cat", "Beach", "Sunset"]
    );
}

#[test]
fn adding_then_removing_the_same_keyword_in_one_sheet_leaves_no_step_to_undo() {
    let mut h = tagged();
    select(&mut h, &[1]);
    h.key("5");
    h.send(Message::Action(Action::EditKeywords));
    submit(&mut h, "Lake");
    h.send(Message::Keyword(KeywordEdit::Remove(path("Lake"))));
    h.key("Enter");
    h.key("cmd+z");
    h.flush_writes();
    assert_eq!(h.meta("IMG_3324.HEIC").rating.stars(), 0);
    assert!(on_disk(&h, "IMG_3324.HEIC").is_empty());
}

#[test]
fn a_late_keyword_reply_cannot_put_back_a_batch_that_has_been_undone() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.key("cmd+a");
    h.send(Message::Action(Action::EditKeywords));
    submit(&mut h, "Beach");
    h.key("Enter");
    let replies = h.write_replies();
    assert_eq!(replies.len(), 2);
    h.key("cmd+z");
    for reply in replies {
        h.send(reply);
    }
    for name in ["a.jpg", "b.jpg"] {
        assert!(keywords_of(&h, name).is_empty());
    }
    h.flush_writes();
    for name in ["a.jpg", "b.jpg"] {
        assert!(on_disk(&h, name).is_empty());
    }
}

#[test]
fn redoing_keyword_changes_restores_only_the_words_undo_took_back() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.key("cmd+a");
    h.send(Message::Action(Action::EditKeywords));
    submit(&mut h, "Travel");
    submit(&mut h, "Summer");
    h.key("Enter");
    h.flush_writes();
    tag_on_disk(&h.dir, "a.jpg", &["Travel", "Beach"]);
    h.send(Message::WindowFocused);
    h.key("cmd+z");
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg"), ["Beach"]);
    tag_on_disk(&h.dir, "b.jpg", &["Travel", "Elsewhere"]);
    h.send(Message::WindowFocused);
    h.key("cmd+y");
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg"), ["Beach", "Travel"]);
    assert_eq!(on_disk(&h, "b.jpg"), ["Elsewhere", "Summer", "Travel"]);
    h.key("cmd+z");
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg"), ["Beach"]);
    assert_eq!(on_disk(&h, "b.jpg"), ["Elsewhere", "Travel"]);
}
