//! Reads the TVDB id from the text of a `tvshow.nfo` file, which is untrusted.

use entertainarr_core::TvdbId;

const SERIES_URL: &str = "thetvdb.com/?tab=series&id=";

/// From the first `uniqueid` element of type `tvdb` with a valid id, else from a series URL.
pub(crate) fn tvdb_id(text: &str) -> Option<TvdbId> {
    let text = visible(text);
    element_id(&text).or_else(|| url_id(&text))
}

/// The text without comments and CDATA sections; an unterminated one hides the rest.
fn visible(mut text: &str) -> String {
    let mut shown = String::new();
    while let Some(at) = text.find("<!") {
        let (before, from) = text.split_at(at);
        shown.push_str(before);
        let hidden = [("<!--", "-->"), ("<![CDATA[", "]]>")]
            .into_iter()
            .find_map(|(open, close)| Some((from.strip_prefix(open)?, close)));
        if let Some((body, close)) = hidden {
            let Some((_, after)) = body.split_once(close) else {
                return shown;
            };
            shown.push(' ');
            text = after;
        } else {
            shown.push_str("<!");
            text = &from[2..];
        }
    }
    shown.push_str(text);
    shown
}

fn element_id(text: &str) -> Option<TvdbId> {
    // Only what a `<` follows: the text of a cut element may be a shorter number.
    let (closed, _) = text.rsplit_once('<')?;
    closed
        .split('<')
        .skip(1)
        .find_map(|tag| id(tvdb_text(tag.strip_prefix("uniqueid")?)?.trim()))
}

/// The text after a start tag whose `type` attribute is `tvdb`, given what follows its name.
fn tvdb_text(tag: &str) -> Option<&str> {
    let mut rest = tag.strip_prefix(char::is_whitespace)?;
    let mut tvdb = false;
    while let Some((name, value)) = rest.split_once('=') {
        let value = value.trim_start();
        let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let (value, after) = value[1..].split_once(quote)?;
        tvdb |= name.trim() == "type" && value.eq_ignore_ascii_case("tvdb");
        rest = after.trim_start();
        if let Some(text) = rest.strip_prefix('>') {
            return tvdb.then_some(text);
        }
    }
    None
}

fn url_id(text: &str) -> Option<TvdbId> {
    // Only past the last tag: a link in the plot may name another series.
    let tail = text.rsplit_once('>').map_or(text, |(_, tail)| tail);
    let (_, after) = tail.split_once(SERIES_URL)?;
    id(after.split(|c: char| !c.is_ascii_digit()).next()?)
}

fn id(digits: &str) -> Option<TvdbId> {
    TvdbId::new(digits.parse().ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sonarr_kodi_and_url_shapes_give_the_tvdb_id() {
        let rows = [
            (
                "only type tvdb",
                r#"<uniqueid type="imdb">tt0944947</uniqueid><uniqueid type="tmdb">1399</uniqueid>
                   <uniqueid type="tvdb">121361</uniqueid>"#,
            ),
            ("case", r#"<uniqueid type="TVDB">121361</uniqueid>"#),
            ("single quotes", "<uniqueid type='tvdb'>121361</uniqueid>"),
            (
                "position and space",
                "<uniqueid default=\"true\"\n type = \"tvdb\">121361</uniqueid>",
            ),
            (
                "comment",
                r#"<!-- <uniqueid type="tvdb">5</uniqueid> --><uniqueid type="tvdb">121361</uniqueid>"#,
            ),
            (
                "CDATA",
                r#"<plot><![CDATA[<uniqueid type="tvdb">5</uniqueid>]]></plot>
                   <uniqueid type="tvdb">121361</uniqueid>"#,
            ),
            ("trim", "<uniqueid type=\"tvdb\">\n  121361 \n</uniqueid>"),
            (
                "first valid",
                r#"<!DOCTYPE tvshow><uniqueid type="tvdb">0</uniqueid>
                   <uniqueid type="tvdb">121361</uniqueid><uniqueid type="tvdb">5</uniqueid>"#,
            ),
            (
                "element over URL",
                r#"<uniqueid type="tvdb">121361</uniqueid> thetvdb.com/?tab=series&id=5"#,
            ),
            ("URL alone", "https://www.thetvdb.com/?tab=series&id=121361"),
            (
                "URL after XML",
                "<tvshow></tvshow>\nhttps://www.thetvdb.com/?tab=series&id=121361\n",
            ),
            (
                "URL with more",
                "thetvdb.com/?tab=series&id=121361&x=1 thetvdb.com/?tab=series&id=5",
            ),
            (
                "> in a value",
                r#"<uniqueid a=">" type="tvdb">121361</uniqueid>"#,
            ),
        ];
        for (row, text) in rows {
            assert_eq!(tvdb_id(text), TvdbId::new(121_361), "{row}");
        }
    }

    #[test]
    fn other_text_gives_no_tvdb_id() {
        let rows = [
            ("empty", ""),
            ("id element", "<tvshow><id>121361</id></tvshow>"),
            ("subtype", r#"<uniqueid subtype="tvdb">5</uniqueid>"#),
            (
                "type in a value",
                r#"<uniqueid default='type="tvdb"' type="imdb">5</uniqueid>"#,
            ),
            ("uniqueids", r#"<uniqueids type="tvdb">5</uniqueids>"#),
            ("commented URL", "<!-- thetvdb.com/?tab=series&id=5 -->"),
            (
                "unterminated comment",
                r#"<!-- <uniqueid type="tvdb">5</uniqueid>"#,
            ),
            ("CDATA URL", "<![CDATA[thetvdb.com/?tab=series&id=5]]>"),
            ("cut text", r#"<uniqueid type="tvdb">1213"#),
            ("no tag", r#"uniqueid type="tvdb">5</x>"#),
            (
                "URL in the plot",
                r#"<plot>Spin-off of https://www.thetvdb.com/?tab=series&id=5</plot><uniqueid type="imdb">tt1</uniqueid>"#,
            ),
            (
                "unterminated CDATA",
                "<![CDATA[thetvdb.com/?tab=series&id=5",
            ),
        ];
        for (row, text) in rows {
            assert_eq!(tvdb_id(text), None, "{row}");
        }
        for value in ["0", "", "tt5", "4294967296"] {
            let text = format!(r#"<uniqueid type="tvdb">{value}</uniqueid>"#);
            assert_eq!(tvdb_id(&text), None, "element {value:?}");
        }
        for value in ["0", "x5", "4294967296"] {
            let text = format!("{SERIES_URL}{value}");
            assert_eq!(tvdb_id(&text), None, "URL {value}");
        }
    }
}
