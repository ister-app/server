package app.ister.disk.scanner;

import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.regex.MatchResult;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import java.util.stream.Stream;

/**
 * Splits an {@code artist} tag into the primary artist and its featured guests, so a track credited
 * as "Blu Cantrell ft. Sean Paul" lands on both artists' pages instead of creating a third one.
 *
 * <p>Only "feat."/"ft."/"featuring" is split on. An ampersand is never a split: "Simon &amp;
 * Garfunkel", "Mumford &amp; Sons" and "Nick &amp; Simon" are single acts and nothing in the tag
 * tells them apart from a collaboration — inventing an artist is worse than missing a credit.
 * Within the featured part the context is unambiguous, so "feat. A &amp; B" does yield two guests.
 */
public final class ArtistTagParser {
    // The patterns hold no repetition at all: the whitespace and bracket runs around a separator
    // are trimmed in Java instead, so a long tag can never be rescanned at every offset in a run.
    private static final Pattern FEATURING =
            Pattern.compile("\\b(?:featuring|feat|ft)\\b\\.?", Pattern.CASE_INSENSITIVE);
    private static final Pattern GUEST_SEPARATOR =
            Pattern.compile("[,&/+]|\\band\\b", Pattern.CASE_INSENSITIVE);
    // The separators of a collaboration credit: "A & B", "A, B", "A / B", "A + B", and the ";"
    // ffprobe joins a multi-valued artist tag with. "&" and "+" need spaces around them, so
    // "R&B" or "Florence+the Machine" never come apart here.
    private static final Pattern COLLABORATION_SEPARATOR = Pattern.compile("\\s&\\s|\\s\\+\\s|[,;/]");

    // Everything that can stand between two artists of one credit. Which of them really do is only
    // known when the number of artists is; the strong ones are never part of a name.
    private static final Pattern CREDIT_SEPARATOR = Pattern.compile(
            "(?<strong>;|\\b(?:featuring|feat|ft|with|versus|vs)\\b\\.?)|,\\s(?:and|&)\\s|[,/]|\\s(?:&|\\+|x|×|and)\\s",
            Pattern.CASE_INSENSITIVE);
    /** Every way to pick among this many separators is tried, so the number is kept small. */
    private static final int MAX_WEAK_SEPARATORS = 10;
    private static final Pattern MUSICBRAINZ_ID =
            Pattern.compile("\\b[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}\\b", Pattern.CASE_INSENSITIVE);

    private ArtistTagParser() {
    }

    /** The primary artist and its featured guests; the guest list is empty for a plain tag. */
    public record Credits(String primary, List<String> featured) {
    }

    public static Credits parse(String tag) {
        if (tag == null || tag.isBlank()) return new Credits(null, List.of());
        String cleaned = tag.strip();
        Matcher matcher = FEATURING.matcher(cleaned);
        if (!matcher.find()) return new Credits(cleaned, List.of());
        String primary = stripSeparators(cleaned.substring(0, matcher.start()));
        if (primary.isEmpty()) {
            // A tag that is nothing but "feat. X" carries no primary artist at all.
            return new Credits(cleaned, List.of());
        }
        String guestPart = stripSeparators(cleaned.substring(matcher.end()));
        List<String> featured = new ArrayList<>();
        for (String guest : GUEST_SEPARATOR.split(guestPart)) {
            String name = guest.strip();
            if (!name.isEmpty() && !name.equalsIgnoreCase(primary)) featured.add(name);
        }
        return new Credits(primary, List.copyOf(featured));
    }

    /** Strips the whitespace and brackets that surround a separator: "Robin Schulz (" → "Robin Schulz". */
    private static String stripSeparators(String part) {
        int start = 0;
        int end = part.length();
        while (start < end && isSeparator(part.charAt(start))) start++;
        while (end > start && isSeparator(part.charAt(end - 1))) end--;
        return part.substring(start, end);
    }

    private static boolean isSeparator(char c) {
        return Character.isWhitespace(c) || c == '(' || c == '[' || c == ')' || c == ']';
    }

    /**
     * The performers a primary artist would stand for if it were a collaboration: "Victoria Justice
     * &amp; Elizabeth Gillies" → both names. This only splits; whether the credit really is two
     * people is the caller's call ("Mumford &amp; Sons" splits just the same here). A name without
     * a separator, or with an empty part, comes back as the single name.
     */
    public static List<String> collaborators(String primary) {
        if (primary == null || primary.isBlank()) return List.of();
        List<String> parts = new ArrayList<>();
        for (String part : COLLABORATION_SEPARATOR.split(primary, -1)) {
            String name = part.strip();
            if (name.isEmpty()) return List.of(primary.strip());
            if (parts.stream().noneMatch(name::equalsIgnoreCase)) parts.add(name);
        }
        return List.copyOf(parts);
    }

    /** How many different artists a MusicBrainz artist id tag names, whatever the ids are joined with. */
    public static int countMusicBrainzIds(String tag) {
        if (tag == null) return 0;
        return (int) MUSICBRAINZ_ID.matcher(tag).results()
                .map(id -> id.group().toLowerCase(Locale.ROOT)).distinct().count();
    }

    /**
     * The names in an {@code ARTISTS} tag, which taggers such as Picard write next to {@code artist}
     * with one value per artist. Empty when the tag names fewer than two, or when it contradicts the
     * number of MusicBrainz ids ({@code artists}, below two when the file does not tell).
     */
    public static List<String> listedArtists(String tag, int artists) {
        if (tag == null) return List.of();
        List<String> names = values(tag, ";");
        // ID3v2.3 joins with a slash; "AC/DC" makes that readable only when the number is known.
        if (artists > 1 && names.size() != artists) names = values(tag, "/");
        return names.size() > 1 && (artists < 2 || names.size() == artists) ? names : List.of();
    }

    private static List<String> values(String tag, String separator) {
        return Stream.of(tag.split(separator)).map(String::strip).filter(name -> !name.isEmpty()).toList();
    }

    /**
     * Every way to read a credit as exactly {@code artists} names. "Mumford &amp; Sons with Hozier"
     * by two artists can only be split on "with"; "Tyler, The Creator &amp; Kali Uchis" by two has
     * two readings, and the caller has to know the artists to choose. Empty when the credit does not
     * hold that many names.
     */
    public static List<List<String>> splitInto(String credit, int artists) {
        List<MatchResult> separators = CREDIT_SEPARATOR.matcher(credit).results().toList();
        List<MatchResult> weak = separators.stream().filter(s -> s.group("strong") == null).toList();
        int weakNeeded = artists - 1 - (separators.size() - weak.size());
        if (weakNeeded < 0 || weakNeeded > weak.size() || weak.size() > MAX_WEAK_SEPARATORS) return List.of();

        List<List<String>> readings = new ArrayList<>();
        for (int chosen = 0; chosen < 1 << weak.size(); chosen++) {
            if (Integer.bitCount(chosen) != weakNeeded) continue;
            int choice = chosen;
            List<String> names = cut(credit, separators.stream()
                    .filter(s -> !weak.contains(s) || (choice >> weak.indexOf(s) & 1) == 1)
                    .toList());
            if (names.stream().noneMatch(String::isEmpty)) readings.add(names);
        }
        return List.copyOf(readings);
    }

    private static List<String> cut(String credit, List<MatchResult> separators) {
        List<String> names = new ArrayList<>();
        int from = 0;
        for (MatchResult separator : separators) {
            names.add(stripSeparators(credit.substring(from, separator.start())));
            from = separator.end();
        }
        names.add(stripSeparators(credit.substring(from)));
        return List.copyOf(names);
    }

    /** The primary artist of a tag, or null when the tag is empty. */
    public static String primary(String tag) {
        return parse(tag).primary();
    }
}
