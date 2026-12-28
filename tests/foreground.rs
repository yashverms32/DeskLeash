use deskleash::win;

#[test]
#[ignore = "requires an interactive Windows desktop"]
fn foreground_window() {
    win::initialize().unwrap();
    let result = win::capture(None).unwrap();
    assert!(!result.window.hwnd.is_empty());
    assert!(!result.window.class_name.is_empty());
}

#[test]
#[ignore = "requires an interactive Windows desktop"]
fn foreground_tree() {
    win::initialize().unwrap();
    let result = win::capture(Some(Default::default())).unwrap();
    assert!(!result.tree.unwrap().elements.is_empty());
}
