//! The two pages a person sees: where they sign in, and where they approve a device.

/// The texts of the pages, in the language of the browser.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Language {
    English,
    Dutch,
}

impl Language {
    /// Dutch for a browser that prefers it, English for every other.
    pub fn of(accept_language: Option<&str>) -> Self {
        let first = accept_language.unwrap_or_default().split(',').next().unwrap_or_default().trim().to_lowercase();
        if first.starts_with("nl") { Self::Dutch } else { Self::English }
    }

    fn code(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::Dutch => "nl",
        }
    }

    pub fn text(self, text: Text) -> &'static str {
        use Language::{Dutch, English};
        match (text, self) {
            (Text::SignIn, English) => "Sign in",
            (Text::SignIn, Dutch) => "Aanmelden",
            (Text::Username, English) => "User name",
            (Text::Username, Dutch) => "Gebruikersnaam",
            (Text::Password, English) => "Password",
            (Text::Password, Dutch) => "Wachtwoord",
            (Text::Wrong, English) => "That user name and password do not match.",
            (Text::Wrong, Dutch) => "Die gebruikersnaam en dat wachtwoord horen niet bij elkaar.",
            (Text::Wait, English) => "Too many wrong passwords. Wait half a minute and try again.",
            (Text::Wait, Dutch) => "Te veel verkeerde wachtwoorden. Wacht een halve minuut en probeer het opnieuw.",
            (Text::Failed, English) => "Signing in does not work right now. Try again in a moment.",
            (Text::Failed, Dutch) => "Aanmelden lukt nu niet. Probeer het zo opnieuw.",
            (Text::NotAllowed, English) => "This sign-in was not started by a player this server knows.",
            (Text::NotAllowed, Dutch) => "Deze aanmelding is niet begonnen door een speler die deze server kent.",
            (Text::Device, English) => "Sign a device in",
            (Text::Device, Dutch) => "Een apparaat aanmelden",
            (Text::DeviceCode, English) => "The code on the device",
            (Text::DeviceCode, Dutch) => "De code op het apparaat",
            (Text::UnknownCode, English) => "No device shows that code, or it waited too long. Start again on the device.",
            (Text::UnknownCode, Dutch) => {
                "Geen apparaat toont die code, of het heeft te lang gewacht. Begin opnieuw op het apparaat."
            }
            (Text::Approved, English) => "The device is signed in. You can close this page.",
            (Text::Approved, Dutch) => "Het apparaat is aangemeld. Je kunt deze pagina sluiten.",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Text {
    SignIn,
    Username,
    Password,
    Wrong,
    Wait,
    Failed,
    NotAllowed,
    Device,
    DeviceCode,
    UnknownCode,
    Approved,
}

pub fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

const STYLE: &str = "\
:root{color-scheme:light dark}\
body{margin:0;min-height:100vh;display:grid;place-items:center;font:16px/1.5 system-ui,sans-serif;\
background:Canvas;color:CanvasText}\
main{width:min(22rem,calc(100vw - 3rem))}\
h1{font-size:1.5rem;margin:0}\
p.server{margin:.25rem 0 1.5rem;opacity:.7}\
label{display:block;margin-top:1rem;font-size:.875rem}\
input{box-sizing:border-box;width:100%;margin-top:.25rem;padding:.625rem .75rem;font:inherit;\
border:1px solid color-mix(in srgb,CanvasText 30%,transparent);border-radius:.5rem;background:Field;color:FieldText}\
button{width:100%;margin-top:1.5rem;padding:.75rem;font:inherit;font-weight:600;border:0;border-radius:.5rem;\
background:#3584e4;color:#fff;cursor:pointer}\
p.message{margin:1rem 0 0;padding:.625rem .75rem;border-radius:.5rem;\
background:color-mix(in srgb,#e01b24 15%,transparent)}\
p.done{margin:1.5rem 0 0}";

fn page(language: Language, title: &str, server: &str, body: &str) -> String {
    format!(
        "<!DOCTYPE html>\n<html lang=\"{lang}\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <meta name=\"robots\" content=\"noindex\"><title>{title} · {server}</title>\
         <style>{STYLE}</style></head><body><main><h1>{title}</h1><p class=\"server\">{server}</p>{body}</main></body></html>",
        lang = language.code(),
        title = escape(title),
        server = escape(server),
    )
}

fn message(language: Language, text: Option<Text>) -> String {
    text.map(|text| format!("<p class=\"message\" role=\"alert\">{}</p>", escape(language.text(text)))).unwrap_or_default()
}

fn credentials(language: Language, username: &str) -> String {
    format!(
        "<label>{user}<input name=\"username\" value=\"{value}\" autocomplete=\"username\" autocapitalize=\"none\" \
         required {focus_user}></label>\
         <label>{password}<input name=\"password\" type=\"password\" autocomplete=\"current-password\" required \
         {focus_password}></label>",
        user = escape(language.text(Text::Username)),
        password = escape(language.text(Text::Password)),
        value = escape(username),
        focus_user = if username.is_empty() { "autofocus" } else { "" },
        focus_password = if username.is_empty() { "" } else { "autofocus" },
    )
}

/// The sign-in page of a login a player started. `kept` are the fields of the player's
/// request, which come back with the form.
pub fn sign_in(language: Language, server: &str, kept: &[(&str, &str)], username: &str, problem: Option<Text>) -> String {
    let hidden: String = kept
        .iter()
        .map(|(name, value)| format!("<input type=\"hidden\" name=\"{}\" value=\"{}\">", escape(name), escape(value)))
        .collect();
    let body = format!(
        "<form method=\"post\">{hidden}{problem}{fields}<button>{action}</button></form>",
        problem = message(language, problem),
        fields = credentials(language, username),
        action = escape(language.text(Text::SignIn)),
    );
    page(language, language.text(Text::SignIn), server, &body)
}

/// A page with only a message: a login that cannot be.
pub fn refusal(language: Language, server: &str, problem: Text) -> String {
    page(language, language.text(Text::SignIn), server, &message(language, Some(problem)))
}

/// Where somebody types the code their television shows.
pub fn device(language: Language, server: &str, user_code: &str, username: &str, problem: Option<Text>) -> String {
    let body = format!(
        "<form method=\"post\">{problem}<label>{label}<input name=\"user_code\" value=\"{code}\" autocomplete=\"off\" \
         autocapitalize=\"characters\" required {focus}></label>{fields}<button>{action}</button></form>",
        problem = message(language, problem),
        label = escape(language.text(Text::DeviceCode)),
        code = escape(user_code),
        focus = if user_code.is_empty() { "autofocus" } else { "" },
        fields = credentials(language, if user_code.is_empty() { "" } else { username }),
        action = escape(language.text(Text::SignIn)),
    );
    page(language, language.text(Text::Device), server, &body)
}

pub fn device_approved(language: Language, server: &str) -> String {
    let body = format!("<p class=\"done\">{}</p>", escape(language.text(Text::Approved)));
    page(language, language.text(Text::Device), server, &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_language_is_that_of_the_browser() {
        assert_eq!(Language::of(Some("nl-NL,nl;q=0.9,en;q=0.8")), Language::Dutch);
        assert_eq!(Language::of(Some("en-GB,nl;q=0.5")), Language::English);
        assert_eq!(Language::of(Some("de")), Language::English);
        assert_eq!(Language::of(None), Language::English);
    }

    #[test]
    fn what_a_player_sent_cannot_become_markup() {
        let html = sign_in(
            Language::English,
            "<b>Home</b>",
            &[("state", "\"><script>alert(1)</script>")],
            "a\"b",
            Some(Text::Wrong),
        );
        assert!(!html.contains("<script>"));
        assert!(!html.contains("<b>Home</b>"));
        assert!(html.contains("value=\"&quot;&gt;&lt;script&gt;alert(1)&lt;/script&gt;\""));
        assert!(html.contains("value=\"a&quot;b\""));
        assert!(html.contains("do not match"));
    }
}
