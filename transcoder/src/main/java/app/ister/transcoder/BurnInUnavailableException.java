package app.ister.transcoder;

/** A subtitle was asked to be burned in on a server whose FFmpeg cannot draw that kind of subtitle. */
public class BurnInUnavailableException extends RuntimeException {

    public BurnInUnavailableException(String message) {
        super(message);
    }
}
