package app.ister.transcoder;

import app.ister.core.utils.Jaffree;
import lombok.RequiredArgsConstructor;
import org.springframework.stereotype.Component;

/**
 * Which subtitles this node's FFmpeg can burn in. There is no switch for it: it comes with the
 * re-encoded variants, as far as the FFmpeg build goes. Text needs the {@code subtitles} filter
 * (libass), pictures only the {@code overlay} filter every build has.
 * <p>
 * Asked of FFmpeg at runtime and not a bean condition: those are frozen when the native image
 * is built.
 */
@Component
@RequiredArgsConstructor
public class BurnInSupport {

    private final Jaffree jaffree;

    /** Text subtitles: SRT, ASS/SSA, mov_text and whatever else libass is handed by FFmpeg. */
    public boolean text() {
        return jaffree.hasFilter("subtitles");
    }

    /** Bitmap subtitles: PGS, VobSub, DVB. */
    public boolean bitmap() {
        return jaffree.hasFilter("overlay");
    }
}
