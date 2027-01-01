use ister_disk::scanner::artist_tag;

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| (*v).to_owned()).collect()
}

#[test]
fn splits_the_featured_guest_off_the_primary_artist() {
    for (tag, primary, guest) in [
        ("Mark Mancina feat. Phil Collins", "Mark Mancina", "Phil Collins"),
        ("BLU CANTRELL  FT. SEAN PAUL", "BLU CANTRELL", "SEAN PAUL"),
        ("Eminem ft Dido", "Eminem", "Dido"),
        ("Jay-Z Featuring Alicia Keys", "Jay-Z", "Alicia Keys"),
        ("Robin Schulz (feat. Jasmine Thompson)", "Robin Schulz", "Jasmine Thompson"),
        ("Calvin Harris [ft. Rihanna]", "Calvin Harris", "Rihanna"),
    ] {
        let credits = artist_tag::parse(Some(tag));
        assert_eq!(Some(primary), credits.primary.as_deref(), "{tag}");
        assert_eq!(strings(&[guest]), credits.featured, "{tag}");
    }
}

#[test]
fn never_splits_anything_but_featuring() {
    for tag in [
        // Band names, not collaborations: an ampersand is never a split.
        "Simon & Garfunkel",
        "Mumford & Sons",
        "Nick & Simon",
        "Earth, Wind & Fire",
        "AC/DC",
        "Years & Years",
        "Florence + the Machine",
        // "ft" only counts as a word, never inside one.
        "Fatboy Slim",
        "Daft Punk",
        "Left Boy",
    ] {
        let credits = artist_tag::parse(Some(tag));
        assert_eq!(Some(tag), credits.primary.as_deref());
        assert!(credits.featured.is_empty(), "{tag}");
    }
}

#[test]
fn splits_several_guests_inside_the_featured_part() {
    let credits = artist_tag::parse(Some("David Guetta feat. Sia & Fetty Wap"));
    assert_eq!(Some("David Guetta"), credits.primary.as_deref());
    assert_eq!(strings(&["Sia", "Fetty Wap"]), credits.featured);
}

#[test]
fn keeps_a_tag_that_is_nothing_but_a_feature_as_is() {
    let credits = artist_tag::parse(Some("feat. Sean Paul"));
    assert_eq!(Some("feat. Sean Paul"), credits.primary.as_deref());
    assert!(credits.featured.is_empty());
}

#[test]
fn drops_a_guest_that_repeats_the_primary_artist() {
    let credits = artist_tag::parse(Some("Anouk feat. anouk"));
    assert_eq!(Some("Anouk"), credits.primary.as_deref());
    assert!(credits.featured.is_empty());
}

#[test]
fn handles_blank_and_null_tags() {
    assert_eq!(None, artist_tag::primary(None));
    assert_eq!(None, artist_tag::primary(Some("  ")));
}

#[test]
fn primary_returns_the_artist_without_guests() {
    assert_eq!(Some("Mark Mancina"), artist_tag::primary(Some("Mark Mancina feat. Phil Collins")).as_deref());
}

#[test]
fn collaborators_splits_on_every_collaboration_separator() {
    for (name, expected) in [
        ("Victoria Justice & Elizabeth Gillies", "Victoria Justice,Elizabeth Gillies"),
        ("Sean Paul & David Guetta & Becky G", "Sean Paul,David Guetta,Becky G"),
        ("Marco Borsato;Guus Meeuwis", "Marco Borsato,Guus Meeuwis"),
        ("Earth, Wind & Fire", "Earth,Wind,Fire"),
        ("Alan Walker / Ava Max", "Alan Walker,Ava Max"),
        ("Anouk + Anouk", "Anouk"),
    ] {
        let expected: Vec<String> = expected.split(',').map(str::to_owned).collect();
        assert_eq!(expected, artist_tag::collaborators(Some(name)), "{name}");
    }
}

#[test]
fn collaborators_keeps_a_name_without_a_clean_split_whole() {
    for name in ["Adele", "R&B Allstars", "Florence+the Machine", "AC/", ", Adele"] {
        assert_eq!(strings(&[name.trim()]), artist_tag::collaborators(Some(name)), "{name}");
    }
}

#[test]
fn splits_a_credit_into_a_known_number_of_artists() {
    for (credit, artists, expected) in [
        ("Mumford & Sons with Hozier", 2, "Mumford & Sons;Hozier"),
        ("Earth, Wind & Fire feat. The Emotions", 2, "Earth, Wind & Fire;The Emotions"),
        ("Queen & David Bowie", 2, "Queen;David Bowie"),
        ("A, B, and C", 3, "A;B;C"),
        ("AC/DC vs. Iron Maiden", 2, "AC/DC;Iron Maiden"),
        ("Robin Schulz (feat. Jasmine Thompson)", 2, "Robin Schulz;Jasmine Thompson"),
    ] {
        let expected: Vec<String> = expected.split(';').map(str::to_owned).collect();
        assert_eq!(vec![expected], artist_tag::split_into(credit, artists), "{credit}");
    }
}

#[test]
fn returns_every_reading_of_an_ambiguous_credit() {
    assert_eq!(
        vec![strings(&["Tyler", "The Creator & Kali Uchis"]), strings(&["Tyler, The Creator", "Kali Uchis"])],
        artist_tag::split_into("Tyler, The Creator & Kali Uchis", 2)
    );
}

#[test]
fn reads_nothing_when_the_number_does_not_fit() {
    assert!(artist_tag::split_into("Hozier", 2).is_empty());
    assert!(artist_tag::split_into("A feat. B with C", 2).is_empty());
}

#[test]
fn counts_musicbrainz_ids_however_they_are_joined() {
    let one = "c44e9c22-ef82-4a77-9bcd-af6c958446d6";
    let two = "b5d6b4f5-0000-4a77-9bcd-af6c958446d6";
    assert_eq!(2, artist_tag::count_musicbrainz_ids(Some(&format!("{one};{two}"))));
    assert_eq!(2, artist_tag::count_musicbrainz_ids(Some(&format!("{one}/{two}"))));
    assert_eq!(1, artist_tag::count_musicbrainz_ids(Some(&format!("{one};{}", one.to_uppercase()))));
    assert_eq!(0, artist_tag::count_musicbrainz_ids(Some("nothing")));
    assert_eq!(0, artist_tag::count_musicbrainz_ids(None));
}

#[test]
fn lists_the_artists_tag() {
    assert_eq!(strings(&["Mumford & Sons", "Hozier"]), artist_tag::listed_artists(Some("Mumford & Sons;Hozier"), 0));
    assert_eq!(strings(&["Mumford & Sons", "Hozier"]), artist_tag::listed_artists(Some("Mumford & Sons/Hozier"), 2));
    assert!(artist_tag::listed_artists(Some("AC/DC"), 0).is_empty());
    assert!(artist_tag::listed_artists(Some("A;B;C"), 2).is_empty());
    assert!(artist_tag::listed_artists(None, 2).is_empty());
}
