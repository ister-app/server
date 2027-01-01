use ister_disk::scanner::vdf;

#[test]
fn parses_an_app_manifest() {
    let acf = "\"AppState\"\n{\n\t\"appid\"\t\t\"413150\"\n\t\"Universe\"\t\t\"1\"\n\t\"name\"\t\t\"Stardew Valley\"\n\t\"StateFlags\"\t\t\"4\"\n\t\"installdir\"\t\t\"Stardew Valley\"\n\t\"buildid\"\t\t\"12345678\"\n\t\"SizeOnDisk\"\t\t\"600000000\"\n\t\"UserConfig\"\n\t{\n\t\t\"language\"\t\t\"english\"\n\t}\n\t\"InstalledDepots\"\n\t{\n\t\t\"413151\"\n\t\t{\n\t\t\t\"manifest\"\t\t\"1\"\n\t\t}\n\t}\n}\n";
    let document = vdf::parse(acf).unwrap();
    let state = document.body();
    assert_eq!(Some(413150), state.number("appid"));
    assert_eq!(Some("Stardew Valley"), state.string("name"));
    assert_eq!(Some("Stardew Valley"), state.string("InstallDir"), "case-insensitive");
    assert_eq!(Some("english"), state.map("UserConfig").unwrap().string("language"));
    assert!(state.map("InstalledDepots").unwrap().get("413151").is_some());
}

#[test]
fn handles_escapes_comments_and_unquoted_tokens() {
    let document = "// a comment\n\"libraryfolders\"\n{\n\t\"0\" { \"path\" \"C:\\\\Program Files (x86)\\\\Steam\" \"label\" \"\" }\n\t1 { path \"/home/me/.steam/steam\" }\n\t\"quoted\" \"say \\\"hi\\\"\"\n}\n";
    let parsed = vdf::parse(document).unwrap();
    let body = parsed.body();
    assert_eq!(Some("C:\\Program Files (x86)\\Steam"), body.map("0").unwrap().string("path"));
    assert_eq!(Some("/home/me/.steam/steam"), body.map("1").unwrap().string("path"));
    assert_eq!(Some("say \"hi\""), body.string("quoted"));
}

#[test]
fn rejects_unterminated_blocks() {
    assert_eq!(Err(vdf::VdfError::UnterminatedBlock), vdf::parse("\"a\" { \"b\" \"c\""));
    assert_eq!(Err(vdf::VdfError::UnterminatedString), vdf::parse("\"a\" \"unterminated"));
}
