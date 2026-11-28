package app.ister.core.eventdata;

import lombok.AccessLevel;
import lombok.EqualsAndHashCode;
import lombok.Getter;
import lombok.NoArgsConstructor;
import lombok.experimental.SuperBuilder;

import java.util.UUID;

/** A photo or video the scanner (or an upload) registered in a PHOTO library; the handler reads the file. */
@EqualsAndHashCode(callSuper = true)
@Getter
@SuperBuilder
@NoArgsConstructor(access = AccessLevel.PUBLIC)
public class PhotoFileFoundData extends MessageData {
    private UUID directoryEntityUUID;
    private UUID photoAssetEntityUUID;
    private String path;
}
