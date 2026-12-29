use music::testing::TestLibrary;

use crate::common::{assert_snapshot, music};

#[test]
fn test_preview_templates() {
    let library = TestLibrary::empty();
    let output = music(&library, &["config", "preview-templates"]).run();
    assert_snapshot("preview_templates.txt", &output.stdout);
}
