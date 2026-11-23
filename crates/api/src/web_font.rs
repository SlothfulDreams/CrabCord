//! gg sans, Discord's typeface, found the way the web app finds it: the app
//! page links its stylesheets, whose `@font-face` rules name the font files.

/// One of the typeface's files, as served: WOFF2.
pub struct WebFont {
    pub weight: u16,
    pub italic: bool,
    pub woff2: Vec<u8>,
}

use crate::http::{PageAsset, fetch_page_asset};

const FAMILY: &str = "gg sans";

/// The weights the app draws text in; the web app loads others (800) and
/// italics as it needs them, which CrabCord doesn't.
const WEIGHTS: [u16; 4] = [400, 500, 600, 700];

/// How many stylesheets to look through, from the last linked. The faces
/// sit in the main sheet, linked at or near the end.
const SHEETS_TRIED: usize = 6;

/// Downloads gg sans, or `None` if the page, its stylesheets or the fonts
/// couldn't be had or no longer look as expected.
pub async fn fetch_gg_sans() -> Option<Vec<WebFont>> {
    let (headers, order) = crate::http::navigation_headers();
    let html = crate::http::api_client()
        .get("https://discord.com/app")
        .default_headers(false)
        .headers(headers)
        .orig_headers(order)
        .send()
        .await
        .ok()?
        .text()
        .await
        .ok()?;
    let mut faces = Vec::new();
    for sheet in stylesheets(&html).into_iter().rev().take(SHEETS_TRIED) {
        let url = format!("https://discord.com{sheet}");
        let Ok(css) = fetch_page_asset(&url, PageAsset::Stylesheet).await else {
            continue;
        };
        faces = font_faces(&String::from_utf8_lossy(&css));
        if !faces.is_empty() {
            break;
        }
    }
    let mut fonts = Vec::new();
    for face in faces
        .into_iter()
        .filter(|f| !f.italic && WEIGHTS.contains(&f.weight))
    {
        let url = format!("https://discord.com{}", face.url);
        let woff2 = fetch_page_asset(&url, PageAsset::Font).await.ok()?;
        fonts.push(WebFont {
            weight: face.weight,
            italic: face.italic,
            woff2,
        });
    }
    (!fonts.is_empty()).then_some(fonts)
}

/// The `/assets/….css` stylesheets a page links, in order.
fn stylesheets(html: &str) -> Vec<&str> {
    html.split("href=\"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .filter(|href| href.starts_with("/assets/") && href.ends_with(".css"))
        .collect()
}

#[derive(Debug, PartialEq)]
struct Face {
    weight: u16,
    italic: bool,
    url: String,
}

/// gg sans's `@font-face` rules in a stylesheet.
fn font_faces(css: &str) -> Vec<Face> {
    css.split("@font-face{")
        .skip(1)
        .filter_map(|rule| {
            let rule = rule.split('}').next()?;
            let mut family = None;
            let (mut weight, mut italic, mut url) = (400, false, None);
            for declaration in rule.split(';') {
                let Some((name, value)) = declaration.split_once(':') else {
                    continue;
                };
                match name.trim() {
                    "font-family" => family = Some(value.trim().trim_matches(['"', '\''])),
                    "font-weight" => weight = value.trim().parse().ok()?,
                    "font-style" => italic = value.trim() == "italic",
                    "src" => {
                        let start = value.find("url(")? + "url(".len();
                        let end = start + value[start..].find(')')?;
                        url = Some(value[start..end].trim_matches(['"', '\'']).to_owned());
                    }
                    _ => {}
                }
            }
            (family? == FAMILY).then_some(Face {
                weight,
                italic,
                url: url.filter(|u| u.starts_with("/assets/"))?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs network access"]
    async fn fetches_gg_sans() {
        let fonts = fetch_gg_sans().await.unwrap();
        let weights: Vec<u16> = fonts.iter().map(|f| f.weight).collect();
        assert_eq!(weights, WEIGHTS);
    }

    #[test]
    fn finds_linked_stylesheets() {
        let html = r#"<link href="/assets/1.css" rel="stylesheet"><script src="/assets/a.js"></script><link href="/assets/2.css" rel="stylesheet">"#;
        assert_eq!(stylesheets(html), ["/assets/1.css", "/assets/2.css"]);
    }

    #[test]
    fn reads_gg_sans_faces() {
        let css = r#".a{color:red}@font-face{font-display:swap;font-family:gg sans;font-style:normal;font-weight:500;src:url("/assets/b2.woff2") format("woff2")}@font-face{font-family:gg sans;font-style:italic;font-weight:400;src:url(/assets/i4.woff2) format("woff2")}@font-face{font-family:Other;font-weight:400;src:url("/assets/o.woff2")}"#;
        assert_eq!(
            font_faces(css),
            [
                Face {
                    weight: 500,
                    italic: false,
                    url: "/assets/b2.woff2".to_owned()
                },
                Face {
                    weight: 400,
                    italic: true,
                    url: "/assets/i4.woff2".to_owned()
                },
            ]
        );
    }
}
