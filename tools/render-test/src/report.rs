use std::fmt::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::compare::escape;

/// How a test that ran ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Passed,
    /// It rendered, but not as expected.
    Failed,
    /// It couldn't render or query.
    Errored,
}

/// What a test that ran left: its status, and what the report shows of it.
/// For a test that didn't pass, its actual, expected and diff images or JSON
/// are in the run's output, in the test's id's directory.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TestResult {
    pub id: String,
    pub status: Status,
    /// Why the test is expected to fail, if it is.
    pub ignored: Option<String>,
    /// Why the test errored or failed.
    pub error: Option<String>,
    /// The fraction of the pixels that differ from the closest expected
    /// image, for a render test that rendered.
    pub difference: Option<f64>,
    /// The size of the render in logical pixels, for a render test that
    /// rendered.
    pub image_size: Option<(u32, u32)>,
    /// The HTML line diff of a query test's features that differ.
    pub query_diff: Option<String>,
    /// The test passes on its own expected images alone, without the
    /// manifest's: those are no longer needed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unneeded_expectations: bool,
}

impl TestResult {
    /// The result of the test `id` that errored with `error`.
    #[must_use]
    pub fn errored(id: &str, ignored: Option<String>, error: String) -> Self {
        TestResult {
            id: id.to_owned(),
            status: Status::Errored,
            ignored,
            error: Some(error),
            difference: None,
            image_size: None,
            query_diff: None,
            unneeded_expectations: false,
        }
    }

    /// Whether the run counts the test as a failure: it didn't pass, and
    /// isn't expected to fail.
    #[must_use]
    pub fn unexpected(&self) -> bool {
        self.status != Status::Passed && self.ignored.is_none()
    }

    /// The test's line in the run's output.
    #[must_use]
    pub fn line(&self) -> String {
        let id = &self.id;
        let mut line = match (&self.ignored, self.status) {
            (Some(reason), Status::Passed) => format!("* ignored passed {id} ({reason})"),
            (Some(reason), _) => format!("* ignored {id} ({reason})"),
            (None, Status::Passed) => format!("* passed {id}"),
            (None, Status::Failed) => format!("* failed {id}"),
            (None, Status::Errored) => format!("* errored {id}"),
        };
        if self.ignored.is_none()
            && let Some(error) = &self.error
        {
            write!(line, "\n  {error}").expect("writing to a String");
        }
        if self.unneeded_expectations {
            line.push_str("\n  passes on its own expected images, without the manifest's");
        }
        line
    }
}

/// How many tests ended how.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Statistics {
    pub passed: usize,
    pub failed: usize,
    pub errored: usize,
    /// Ignored tests that failed or errored, as expected.
    pub ignored: usize,
    /// Ignored tests that passed: their ignores are stale.
    pub ignored_passed: usize,
    /// Tests that pass without the manifest's expectations of them, which
    /// are stale.
    pub unneeded_expectations: usize,
}

impl Statistics {
    #[must_use]
    pub fn of(results: &[TestResult]) -> Self {
        let mut statistics = Statistics::default();
        for result in results {
            let count = match (&result.ignored, result.status) {
                (Some(_), Status::Passed) => &mut statistics.ignored_passed,
                (Some(_), _) => &mut statistics.ignored,
                (None, Status::Passed) => &mut statistics.passed,
                (None, Status::Failed) => &mut statistics.failed,
                (None, Status::Errored) => &mut statistics.errored,
            };
            *count += 1;
            statistics.unneeded_expectations += usize::from(result.unneeded_expectations);
        }
        statistics
    }

    #[must_use]
    pub fn total(&self) -> usize {
        self.passed + self.failed + self.errored + self.ignored + self.ignored_passed
    }

    /// The run's summary lines.
    #[must_use]
    pub fn summary(&self) -> String {
        let total = self.total();
        let mut summary = String::new();
        for (count, what) in [
            (self.passed, "passed"),
            (self.ignored_passed, "passed but are ignored"),
            (self.ignored, "ignored"),
            (self.failed, "failed"),
            (self.errored, "errored"),
        ] {
            if count > 0 {
                let percent = 100.0 * count as f64 / total as f64;
                writeln!(summary, "{count} {what} ({percent:.1}%)").expect("writing to a String");
            }
        }
        if self.unneeded_expectations > 0 {
            writeln!(summary, "{} pass without their expectations", self.unneeded_expectations)
                .expect("writing to a String");
        }
        summary
    }
}

const STYLE: &str = "
body { font: 16px/1.3 -apple-system, BlinkMacSystemFont, 'Helvetica Neue', Helvetica, Arial, sans-serif; padding: 10px; }
h1 { font-size: 28px; }
h2 { font-size: 20px; font-weight: normal; margin: 10px 0; }
img { margin: 0 10px 10px 0; border: 1px dotted #ccc; }
.test { border-top: 1px dotted #bbb; padding-top: 5px; }
.label { color: white; padding: 2px 6px 3px; border-radius: 3px; margin-right: 3px; }
.failed .label, .errored .label { background: red; }
.error { color: red; }
.diff { color: #777; }
pre { font-size: 13px; }
";

/// Swaps an image with its `data-alt-src` while the pointer is over it.
const SCRIPT: &str = "
for (const event of ['mouseover', 'mouseout']) {
  document.addEventListener(event, (e) => {
    const img = e.target;
    if (img.tagName === 'IMG' && img.dataset.altSrc) {
      [img.src, img.dataset.altSrc] = [img.dataset.altSrc, img.src];
    }
  });
}
";

/// `data` as a base64 `data:` URL of a PNG.
fn png_url(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut url = String::from("data:image/png;base64,");
    for chunk in data.chunks(3) {
        let bytes = [chunk[0], chunk.get(1).copied().unwrap_or(0), chunk.get(2).copied().unwrap_or(0)];
        let n = (u32::from(bytes[0]) << 16) | (u32::from(bytes[1]) << 8) | u32::from(bytes[2]);
        for i in 0..4 {
            url.push(if i <= chunk.len() { ALPHABET[(n >> (18 - 6 * i) & 0x3f) as usize] as char } else { '=' });
        }
    }
    url
}

/// The HTML report of a run, which shows the tests that failed or errored
/// unexpectedly, with their images from the run's `output` embedded.
#[must_use]
pub(crate) fn report(results: &[TestResult], output: &Path) -> String {
    let statistics = Statistics::of(results);
    let unexpected: Vec<&TestResult> = results.iter().filter(|result| result.unexpected()).collect();
    let mut html = format!("<!doctype html>\n<meta charset=\"utf-8\">\n<style>{STYLE}</style>\n");
    if unexpected.is_empty() {
        html.push_str("<h1 style=\"color: green\">All tests passed!</h1>\n");
    } else {
        writeln!(html, "<h1 style=\"color: red\">{} tests failed.</h1>", unexpected.len())
            .expect("writing to a String");
    }
    writeln!(html, "<p>{}</p>", statistics.summary().trim_end().replace('\n', ", ")).expect("writing to a String");
    for result in unexpected {
        let status = if result.status == Status::Failed { "failed" } else { "errored" };
        let id = escape(&result.id);
        let mut entry = format!("<div class=\"test {status}\">\n<h2><span class=\"label\">{status}</span> {id}</h2>\n");
        if let Some((width, height)) = result.image_size {
            let image = |file: &str| std::fs::read(output.join(&result.id).join(file)).ok().map(|png| png_url(&png));
            let size = format!("width=\"{width}\" height=\"{height}\"");
            if let Some(actual) = image("actual.png") {
                write!(entry, "<img {size} src=\"{actual}\"").expect("writing to a String");
                if let Some(expected) = result.difference.and_then(|_| image("expected.png")) {
                    write!(entry, " data-alt-src=\"{expected}\"").expect("writing to a String");
                }
                entry.push('>');
            }
            if let Some(diff) = result.difference.and_then(|_| image("diff.png")) {
                write!(entry, "<img {size} src=\"{diff}\">").expect("writing to a String");
            }
            entry.push('\n');
        }
        if let Some(error) = &result.error {
            writeln!(entry, "<p class=\"error\"><strong>Error:</strong> {}</p>", escape(error))
                .expect("writing to a String");
        }
        if let Some(difference) = result.difference {
            writeln!(entry, "<p class=\"diff\"><strong>Diff:</strong> {difference}</p>").expect("writing to a String");
        }
        if let Some(diff) = &result.query_diff {
            entry.push_str(diff);
        }
        entry.push_str("</div>\n");
        html.push_str(&entry);
    }
    writeln!(html, "<script>{SCRIPT}</script>").expect("writing to a String");
    html
}

/// Writes the report of `results`, whose images are in `output`, to `file`.
///
/// # Errors
///
/// When the file doesn't write.
pub(crate) fn write_report(file: &Path, results: &[TestResult], output: &Path) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(file, report(results, output))
}

#[cfg(test)]
mod tests {
    #[test]
    fn png_urls_are_base64() {
        assert_eq!(super::png_url(b""), "data:image/png;base64,");
        assert_eq!(super::png_url(b"f"), "data:image/png;base64,Zg==");
        assert_eq!(super::png_url(b"fo"), "data:image/png;base64,Zm8=");
        assert_eq!(super::png_url(b"foobar"), "data:image/png;base64,Zm9vYmFy");
    }
}
