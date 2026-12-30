//! A web page as markdown.

use std::sync::LazyLock;

use htmd::{
    HtmlToMarkdown,
    options::{NestingDepthLimit, Options},
};

use crate::error::ToolError;

/// What is left out: programs, looks and menus.
const SKIPPED: [&str; 8] = [
    "script", "style", "noscript", "nav", "svg", "iframe", "template", "head",
];
/// Deeper parts are left out. The converter calls itself once for each level, so without a limit a page made
/// for it would overflow the stack and end lazyrig.
const DEPTH_MAX: usize = 256;

static CONVERTER: LazyLock<HtmlToMarkdown> = LazyLock::new(|| {
    HtmlToMarkdown::builder()
        .options(Options {
            nesting_depth_limit: NestingDepthLimit::Omit(DEPTH_MAX),
            ..Options::default()
        })
        .skip_tags(SKIPPED.to_vec())
        .build()
});

/// Converts `html`. Slow on a page that is deeply nested, so the caller sets a time limit.
pub(crate) fn to_markdown(html: &str) -> Result<String, ToolError> {
    CONVERTER.convert(html).map_err(|_| ToolError::Unreadable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_stays_and_the_rest_goes() {
        let html = "<head><title>t</title><style>x{}</style></head><nav>menu</nav><h2>A &amp; B</h2>\
                    <p>see <a href='/x'>this</a></p><ul><li>one</li></ul><pre><code>let x;\n</code></pre>\
                    <script>evil()</script>";
        let got = to_markdown(html).unwrap();
        for want in ["## A \\& B", "see [this](/x)", "one", "let x;"] {
            assert!(got.contains(want), "{want}: {got}");
        }
        for gone in ["menu", "evil", "x{}"] {
            assert!(!got.contains(gone), "{gone}: {got}");
        }
    }

    #[test]
    fn a_page_made_to_overflow_the_stack_does_not() {
        let html = format!("top{}deep", "<div>".repeat(20_000));
        let got = to_markdown(&html).unwrap();
        assert!(got.contains("top") && !got.contains("deep"));
    }
}
