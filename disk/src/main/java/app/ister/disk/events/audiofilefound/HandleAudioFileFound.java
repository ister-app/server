package app.ister.disk.events.audiofilefound;

import app.ister.core.status.ActivityContext;
import app.ister.core.status.ActivitySubjects;
import app.ister.core.entity.AlbumEntity;
import app.ister.core.entity.ChapterEntity;
import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.LibraryEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.entity.MediaFileStreamEntity;
import app.ister.core.entity.MetadataEntity;
import app.ister.core.entity.PersonEntity;
import app.ister.core.entity.TrackCreditEntity;
import app.ister.core.entity.TrackEntity;
import app.ister.core.enums.EventType;
import app.ister.core.enums.LibraryType;
import app.ister.core.enums.ImageType;
import app.ister.core.enums.SearchEntityType;
import app.ister.core.enums.SubtitleFormat;
import app.ister.core.enums.TrackCreditType;
import app.ister.core.eventdata.AudioFileFoundData;
import app.ister.core.eventdata.ImageFoundData;
import app.ister.core.eventdata.TranscodeRequestedData;
import app.ister.core.repository.AlbumRepository;
import app.ister.core.repository.ChapterRepository;
import app.ister.core.repository.DirectoryRepository;
import app.ister.core.repository.ImageRepository;
import app.ister.core.repository.MediaFileRepository;
import app.ister.core.repository.MediaFileStreamRepository;
import app.ister.core.repository.MetadataRepository;
import app.ister.core.repository.TrackCreditRepository;
import app.ister.core.repository.TrackRepository;
import app.ister.core.node.MediaFileInputResolver;
import app.ister.core.service.MessageSender;
import app.ister.core.storage.CacheDirectoryResolver;
import app.ister.core.storage.TmpStoreProvider;
import app.ister.core.storage.CacheStore;
import app.ister.core.storage.PathStrings;
import app.ister.core.storage.ObjectRef;
import app.ister.core.storage.SourceUris;
import app.ister.core.service.ScannerHelperService;
import app.ister.core.service.ServerEventService;
import app.ister.core.Handle;
import app.ister.core.utils.BackgroundFfmpeg;
import app.ister.core.utils.Jaffree;
import app.ister.disk.events.mediafilefound.MediaFileFoundCheckForStreams;
import app.ister.disk.events.mediafilefound.MediaFileFoundGetDuration;
import app.ister.disk.scanner.ArtistTagParser;
import app.ister.disk.scanner.MusicPathObject;
import com.github.kokorin.jaffree.ffprobe.Format;
import lombok.extern.slf4j.Slf4j;
import org.springframework.amqp.rabbit.annotation.RabbitListener;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.stereotype.Service;
import org.springframework.transaction.PlatformTransactionManager;
import org.springframework.transaction.support.TransactionTemplate;
import org.springframework.transaction.support.TransactionSynchronization;
import org.springframework.transaction.support.TransactionSynchronizationManager;

import java.io.IOException;
import java.nio.file.Files;
import java.time.LocalDate;
import java.time.Month;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.Objects;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.Comparator;
import java.util.Optional;
import java.util.Set;
import java.util.UUID;
import java.util.stream.Stream;
import java.util.stream.Collectors;

@Slf4j
@Service
public class HandleAudioFileFound implements Handle<AudioFileFoundData> {

    private final DirectoryRepository directoryRepository;
    private final MediaFileRepository mediaFileRepository;
    private final MediaFileStreamRepository mediaFileStreamRepository;
    private final MetadataRepository metadataRepository;
    private final TrackRepository trackRepository;
    private final TrackCreditRepository trackCreditRepository;
    private final AlbumRepository albumRepository;
    private final ChapterRepository chapterRepository;
    private final ImageRepository imageRepository;
    private final ScannerHelperService scannerHelperService;
    private final MediaFileFoundGetDuration mediaFileFoundGetDuration;
    private final MediaFileFoundCheckForStreams mediaFileFoundCheckForStreams;
    private final AudioFileFoundExtractCoverArt audioFileFoundExtractCoverArt;
    private final MessageSender messageSender;
    private final ServerEventService serverEventService;
    private final Jaffree jaffree;
    private final TransactionTemplate transactionTemplate;
    private final MediaFileInputResolver inputResolver;
    private final CacheDirectoryResolver cacheDirectoryResolver;
    private final TmpStoreProvider tmpStoreProvider;

    /** The nice-wrapped ffmpeg/ffprobe directory: analysis is background work. */
    private final String dirOfFFmpeg;

    @Value("${app.ister.server.tmp-dir}")
    private String tmpDir;

    public HandleAudioFileFound(DirectoryRepository directoryRepository,
                                MediaFileRepository mediaFileRepository,
                                MediaFileStreamRepository mediaFileStreamRepository,
                                MetadataRepository metadataRepository,
                                TrackRepository trackRepository,
                                TrackCreditRepository trackCreditRepository,
                                AlbumRepository albumRepository,
                                ChapterRepository chapterRepository,
                                ImageRepository imageRepository,
                                ScannerHelperService scannerHelperService,
                                MediaFileFoundGetDuration mediaFileFoundGetDuration,
                                MediaFileFoundCheckForStreams mediaFileFoundCheckForStreams,
                                AudioFileFoundExtractCoverArt audioFileFoundExtractCoverArt,
                                MessageSender messageSender,
                                ServerEventService serverEventService,
                                Jaffree jaffree,
                                BackgroundFfmpeg backgroundFfmpeg,
                                MediaFileInputResolver inputResolver,
                                CacheDirectoryResolver cacheDirectoryResolver,
                                TmpStoreProvider tmpStoreProvider,
                                PlatformTransactionManager transactionManager) {
        this.directoryRepository = directoryRepository;
        this.mediaFileRepository = mediaFileRepository;
        this.mediaFileStreamRepository = mediaFileStreamRepository;
        this.metadataRepository = metadataRepository;
        this.trackRepository = trackRepository;
        this.trackCreditRepository = trackCreditRepository;
        this.albumRepository = albumRepository;
        this.chapterRepository = chapterRepository;
        this.imageRepository = imageRepository;
        this.scannerHelperService = scannerHelperService;
        this.mediaFileFoundGetDuration = mediaFileFoundGetDuration;
        this.mediaFileFoundCheckForStreams = mediaFileFoundCheckForStreams;
        this.audioFileFoundExtractCoverArt = audioFileFoundExtractCoverArt;
        this.messageSender = messageSender;
        this.serverEventService = serverEventService;
        this.jaffree = jaffree;
        this.dirOfFFmpeg = backgroundFfmpeg.dir();
        this.inputResolver = inputResolver;
        this.cacheDirectoryResolver = cacheDirectoryResolver;
        this.tmpStoreProvider = tmpStoreProvider;
        this.transactionTemplate = new TransactionTemplate(transactionManager);
    }

    @Override
    public EventType handles() {
        return EventType.AUDIO_FILE_FOUND;
    }

    @RabbitListener(queues = "#{@diskQueueNamingConfig.getAudioFileFoundQueues()}", concurrency = "10")
    @Override
    public void listener(AudioFileFoundData audioFileFoundData) {
        Handle.super.listener(audioFileFoundData);
    }

    /**
     * Everything that shells out to ffprobe/ffmpeg (stream probe, tag read, cover-art extraction)
     * runs outside a transaction; only {@link #persist} holds one, briefly, under the row lock.
     * Ten consumers holding a connection for the length of a probe each starved the pool.
     */
    @Override
    public void handle(AudioFileFoundData messageData) {
        var directoryEntity = directoryRepository.findById(messageData.getDirectoryEntityUUID()).orElseThrow();
        // The lookup and the input resolution need a session: the file's directory is a lazy
        // proxy, and resolving an S3 or remote file reads its storage kind and owning node.
        Loaded loaded = transactionTemplate.execute(status ->
                mediaFileRepository.findByDirectoryEntityAndPath(directoryEntity, messageData.getPath())
                        .map(e -> new Loaded(e, inputResolver.resolve(e)))
                        .orElse(null));
        if (loaded == null) {
            log.warn("AudioFileFound: media file entity not found for path={} directoryId={} — skipping analysis",
                    messageData.getPath(), messageData.getDirectoryEntityUUID());
            return;
        }
        MediaFileEntity entity = loaded.mediaFile();
        String input = loaded.input();
        ActivityContext.report(ActivitySubjects.describe(entity));
        var checkResult = mediaFileFoundCheckForStreams.checkForStreams(entity, input, dirOfFFmpeg);
        long duration = checkResult.durationInMilliseconds() > 0
                ? checkResult.durationInMilliseconds()
                : mediaFileFoundGetDuration.getDurationByDecodingFile(input);
        // The tag read is only worth it when the track/chapter the tags are for exists.
        boolean readTags = (messageData.getTrackEntityUUID() != null && trackRepository.findById(messageData.getTrackEntityUUID()).isPresent())
                || (messageData.getChapterEntityUUID() != null && chapterRepository.findById(messageData.getChapterEntityUUID()).isPresent());
        Format format = readTags ? jaffree.getFFPROBE().setShowFormat(true).setInput(input).execute().getFormat() : null;

        CoverOwner coverOwner = transactionTemplate.execute(status ->
                persist(directoryEntity, messageData, duration, checkResult.streams(), format));

        if (coverOwner != null) {
            extractEmbeddedCoverArt(coverOwner, input, checkResult.hasAttachedPic());
        }
        deleteHlsCache(entity.getId());
    }

    /** The media file row plus what ffmpeg should open for it (a path, or a URL for S3/remote files). */
    record Loaded(MediaFileEntity mediaFile, String input) {
    }

    /** Whose cover an embedded picture would be, resolved inside the transaction (lazy associations). */
    record CoverOwner(MediaFileEntity mediaFile, UUID albumId, UUID bookId) {
    }

    /** The short transaction: lock the row, replace the streams, store duration and tag-derived metadata. */
    private CoverOwner persist(DirectoryEntity directoryEntity, AudioFileFoundData messageData, long duration,
                               List<MediaFileStreamEntity> streams, Format format) {
        Optional<MediaFileEntity> locked = mediaFileRepository.findByDirectoryEntityAndPathForUpdate(directoryEntity, messageData.getPath());
        if (locked.isEmpty()) {
            log.warn("AudioFileFound: media file {} disappeared before it could be saved", messageData.getPath());
            return null;
        }
        UUID entityId = locked.get().getId();
        // native bulk DELETE; clearAutomatically=true evicts all session entities afterwards
        mediaFileStreamRepository.deleteAllByMediaFileEntityId(entityId);
        // reload detached entities with fresh session references
        MediaFileEntity freshEntity = mediaFileRepository.findById(entityId).orElseThrow();
        DirectoryEntity freshDirectory = directoryRepository.findById(directoryEntity.getId()).orElseThrow();
        freshEntity.setDurationInMilliseconds(duration);
        mediaFileRepository.save(freshEntity);
        streams.forEach(s -> mediaFileStreamRepository.upsert(
                new MediaFileStreamRepository.StreamUpsert(
                        s.getCodecName(), s.getCodecType().name(), s.getHeight(), s.getLanguage(),
                        freshEntity.getId(), s.getPath(), s.getStreamIndex(), s.getTitle(), s.getWidth())));

        saveTrackMetadataFromTags(messageData.getTrackEntityUUID(), freshEntity, format,
                isFlatAlbumStructure(freshDirectory, messageData.getPath()));
        saveChapterMetadataFromTags(messageData.getChapterEntityUUID(), freshEntity, format);
        requestPlaylistPreGenerationAfterCommit(freshEntity.getId(), freshDirectory.getName());

        TrackEntity track = freshEntity.getTrackEntity();
        UUID albumId = track != null && track.getAlbumEntity() != null ? track.getAlbumEntity().getId() : null;
        UUID bookId = freshEntity.getChapterEntity() != null && freshEntity.getChapterEntity().getBookEntity() != null
                ? freshEntity.getChapterEntity().getBookEntity().getId() : null;
        return new CoverOwner(freshEntity, albumId, bookId);
    }

    /**
     * Pre-generates the HLS playlists for this track so the first play is a cache hit
     * instead of a queue round-trip. preTranscode stays false: no FFmpeg passes are
     * started, only playlists are written (cheap: audio-only files skip all ffprobes).
     * Sent after commit so the transcoder sees the stream rows upserted above.
     */
    private void requestPlaylistPreGenerationAfterCommit(UUID mediaFileId, String directoryName) {
        if (TransactionSynchronizationManager.isSynchronizationActive()) {
            TransactionSynchronizationManager.registerSynchronization(new TransactionSynchronization() {
                @Override
                public void afterCommit() {
                    sendPlaylistPreGeneration(mediaFileId, directoryName);
                }
            });
        } else {
            sendPlaylistPreGeneration(mediaFileId, directoryName);
        }
    }

    private void sendPlaylistPreGeneration(UUID mediaFileId, String directoryName) {
        messageSender.sendTranscodeRequested(TranscodeRequestedData.builder()
                .eventType(EventType.TRANSCODE_REQUESTED)
                .mediaFileId(mediaFileId)
                .direct(true)
                .transcode(true)
                .subtitleFormat(SubtitleFormat.WEBVTT)
                .build(), directoryName);
    }

    /**
     * Whether the file sits directly in the artist folder ({@code Artist/01 - Title.mp3}) instead of in an
     * album folder. The path then names no album, so every loose single of that artist ends up on one
     * container album named after the artist.
     */
    private boolean isFlatAlbumStructure(DirectoryEntity directory, String path) {
        if (directory.getLibraryEntity() == null || directory.getLibraryEntity().getLibraryType() != LibraryType.MUSIC) {
            return false;
        }
        return new MusicPathObject(directory.getPath(), path, false).isFlatAlbumStructure();
    }

    private void saveTrackMetadataFromTags(UUID trackEntityUUID, MediaFileEntity mediaFile, Format format,
                                           boolean flatAlbumStructure) {
        if (trackEntityUUID == null || format == null) return;
        Optional<TrackEntity> trackOpt = trackRepository.findById(trackEntityUUID);
        if (trackOpt.isEmpty()) return;

        TrackEntity track = trackOpt.get();

        UUID correctedTrackId = correctTrackNumberFromTags(mediaFile, track, format);
        if (!Objects.equals(correctedTrackId, track.getId())) {
            track = trackRepository.findById(correctedTrackId).orElse(track);
        }

        updateTrackArtistFromTag(track, format);

        String title = extractTitle(format, mediaFile.getPath());
        if (title != null) {
            metadataRepository.deleteAll(metadataRepository.findByTrackEntityId(track.getId()));
            metadataRepository.save(MetadataEntity.builder()
                    .title(title)
                    .description(extractDescription(format))
                    .released(extractReleaseDate(format))
                    .genre(extractGenreTag(format))
                    .trackEntity(track)
                    .sourceUri(SourceUris.of(mediaFile.getPath()))
                    .build());
            serverEventService.createSearchIndexEvent(SearchEntityType.TRACK, track.getId());
        }

        saveAlbumMetadataFromTags(track, mediaFile, format, flatAlbumStructure);
    }

    /**
     * Audiobook chapters keep their path-derived number (the ordering is what matters); only the
     * chapter title is taken from the ID3 title tag, falling back to the filename.
     */
    private void saveChapterMetadataFromTags(UUID chapterEntityUUID, MediaFileEntity mediaFile, Format format) {
        if (chapterEntityUUID == null || format == null) return;
        Optional<ChapterEntity> chapterOpt = chapterRepository.findById(chapterEntityUUID);
        if (chapterOpt.isEmpty()) return;

        ChapterEntity chapter = chapterOpt.get();
        String title = extractTitle(format, mediaFile.getPath());
        if (title == null) return;

        metadataRepository.deleteAll(metadataRepository.findByChapterEntityId(chapter.getId()));
        metadataRepository.save(MetadataEntity.builder()
                .title(title)
                .chapterEntity(chapter)
                .sourceUri(SourceUris.of(mediaFile.getPath()))
                .build());
    }

    /**
     * The path-derived artist ({@code AudioScanner}) is the album artist; on compilation albums the
     * per-track performer only exists in the {@code artist} tag. The album keeps its path-derived
     * artist — that is the album's identity for the cover and NFO scanners.
     */
    private void updateTrackArtistFromTag(TrackEntity track, Format format) {
        String tagArtist = extractArtistTag(format);
        if (tagArtist == null) return;
        var library = track.getAlbumEntity().getLibraryEntity();
        List<String> performers = creditedArtists(library, tagArtist, format);
        String primaryName = performers.getFirst();

        PersonEntity primary = primaryName.equals(track.getPersonEntity().getName())
                ? track.getPersonEntity()
                : scannerHelperService.getOrCreatePerson(library, primaryName);
        if (!primary.equals(track.getPersonEntity())) {
            track.setPersonEntity(primary);
            trackRepository.save(track);
        }

        List<PersonEntity> guests = performers.stream().skip(1)
                .map(name -> scannerHelperService.getOrCreatePerson(library, name))
                .toList();
        writeTrackCredits(track, primary, guests);
    }

    /**
     * Everybody a track is credited to, the track artist first. When the file itself tells how many
     * artists there are — an {@code ARTISTS} tag, or several MusicBrainz artist ids — the credit is
     * split into that many, and artists the server does not know yet are believed too. A single id
     * proves nothing: some taggers only write that of the first artist.
     */
    private List<String> creditedArtists(LibraryEntity library, String tagArtist, Format format) {
        int artists = ArtistTagParser.countMusicBrainzIds(
                firstTag(format, "MUSICBRAINZ_ARTISTID", "musicbrainz_artistid", "MusicBrainz Artist Id"));
        List<String> listed = ArtistTagParser.listedArtists(firstTag(format, "ARTISTS", "artists"), artists);
        if (!listed.isEmpty()) return listed;
        if (artists > 1) {
            List<List<String>> readings = ArtistTagParser.splitInto(tagArtist, artists);
            if (readings.size() > 1) {
                readings = readings.stream().filter(names -> allKnown(library, names)).toList();
            }
            if (readings.size() == 1) return readings.getFirst();
        }
        ArtistTagParser.Credits credits = ArtistTagParser.parse(tagArtist);
        return Stream.concat(performersOf(library, credits.primary()).stream(), credits.featured().stream()).toList();
    }

    private boolean allKnown(LibraryEntity library, List<String> names) {
        return names.stream().allMatch(name -> scannerHelperService.findPerson(library, name).isPresent());
    }

    private static String firstTag(Format format, String... names) {
        return Stream.of(names).map(format::getTag).filter(Objects::nonNull).findFirst().orElse(null);
    }

    /**
     * Splits a collaboration credit ("Victoria Justice &amp; Elizabeth Gillies") into its performers,
     * but only when every part is a person the server already knows and the whole name is not an
     * album artist itself. Nothing in the tag tells "Mumford &amp; Sons" or "Selena Gomez &amp; The
     * Scene" apart from a duet — known people are the only evidence, and inventing an artist is worse
     * than missing a credit. The first performer becomes the track artist, the others are credited
     * as featured.
     */
    private List<String> performersOf(LibraryEntity library, String primary) {
        List<String> parts = ArtistTagParser.collaborators(primary);
        if (parts.size() < 2) return List.of(primary);
        boolean isAnAct = scannerHelperService.findPerson(library, primary)
                .filter(albumRepository::existsByPersonEntity)
                .isPresent();
        if (isAnAct) return List.of(primary);
        return allKnown(library, parts) ? parts : List.of(primary);
    }

    /**
     * The credits are rewritten from scratch on every scan of the file: a corrected tag must not
     * leave the previous artist credited, and a re-scan must not double the rows.
     */
    private void writeTrackCredits(TrackEntity track, PersonEntity primary, List<PersonEntity> guests) {
        List<TrackCreditEntity> existing = trackCreditRepository.findByTrackEntity_IdOrderByPositionAsc(track.getId());
        List<PersonEntity> wanted = new ArrayList<>();
        wanted.add(primary);
        guests.stream().filter(guest -> !guest.equals(primary)).forEach(guest -> {
            if (!wanted.contains(guest)) wanted.add(guest);
        });

        List<UUID> wantedIds = wanted.stream().map(PersonEntity::getId).toList();
        List<TrackCreditEntity> stale = existing.stream()
                .filter(credit -> !wantedIds.contains(credit.getPersonEntity().getId()))
                .toList();
        if (!stale.isEmpty()) trackCreditRepository.deleteAll(stale);

        for (int position = 0; position < wanted.size(); position++) {
            PersonEntity person = wanted.get(position);
            TrackCreditType type = position == 0 ? TrackCreditType.PRIMARY : TrackCreditType.FEATURED;
            int index = position;
            TrackCreditEntity credit = existing.stream()
                    .filter(c -> c.getPersonEntity().getId().equals(person.getId()))
                    .findFirst()
                    .orElseGet(() -> TrackCreditEntity.builder().trackEntity(track).personEntity(person)
                            .creditType(type).position(index).build());
            credit.setCreditType(type);
            credit.setPosition(position);
            trackCreditRepository.save(credit);
        }
    }

    /**
     * Album name and release year identify the album ({@code AlbumEntity}'s unique key) and are derived
     * from the path by every scanner. Tag-derived values therefore land here, in metadata, and never on
     * the entity itself — correcting the entity would strand the cover and NFO scanners, which look the
     * album up by its path-derived name and year.
     */
    private void saveAlbumMetadataFromTags(TrackEntity track, MediaFileEntity mediaFile, Format format,
                                           boolean flatAlbumStructure) {
        AlbumEntity album = track.getAlbumEntity();
        if (album == null) return;

        String albumTitle = extractAlbumTitle(format);
        LocalDate released = extractReleaseDate(format);
        String genre = extractGenreTag(format);

        if (albumTitle == null && released == null && genre == null) return;
        // One folder without an artist level is read as one album, but it is just as often an artist
        // folder holding loose singles. There the album tag describes a single and not the folder, and
        // titling the folder after it makes two unrelated albums show the same name in the clients — so
        // the tag is only believed when it names the folder itself.
        if (flatAlbumStructure && !namesTheSameAlbum(albumTitle, album.getName())) return;
        // Tracks of one album are consumed concurrently; without the lock two of them both see no
        // metadata and both insert a row.
        if (albumRepository.findByIdForUpdate(album.getId()).isEmpty()) return;
        List<MetadataEntity> existing = metadataRepository.findByAlbumEntityId(album.getId());
        if (!existing.isEmpty() && !allRowsAreOrphanedLocalFiles(album, existing)) return;

        metadataRepository.deleteAll(existing);
        metadataRepository.save(MetadataEntity.builder()
                .title(albumTitle)
                .released(released)
                .genre(genre)
                .albumEntity(album)
                .sourceUri(SourceUris.of(mediaFile.getPath()))
                .build());
        serverEventService.createSearchIndexEvent(SearchEntityType.ALBUM, album.getId());
    }

    /**
     * Whether a tag title and a folder-derived album name are the same name. A folder cannot hold every
     * character a title can ("200 KM/H …" becomes "200 KM_H …"), so the comparison ignores the
     * separators a rename tends to replace, plus case and a trailing "(YYYY)".
     */
    private static boolean namesTheSameAlbum(String tagTitle, String albumName) {
        return tagTitle != null && albumName != null
                && normalizeAlbumName(tagTitle).equals(normalizeAlbumName(albumName));
    }

    private static String normalizeAlbumName(String name) {
        // Trailing whitespace is stripped first so the pattern is anchored and cannot backtrack.
        return name.stripTrailing().replaceAll("\\(\\d{4}\\)$", "")
                .replaceAll("[\\p{Punct}]+", " ")
                .replaceAll("\\s+", " ")
                .strip()
                .toLowerCase(Locale.ROOT);
    }

    /**
     * True when every metadata row of the album was read from a local file that is no longer one of the
     * album's files (moved out of the folder, or deleted). Such a row can otherwise never heal — the
     * first writer wins — and keeps titling the album after a track that left; a re-scan replaces it.
     * Rows from an NFO or an online provider are richer than tags and are left alone.
     */
    private boolean allRowsAreOrphanedLocalFiles(AlbumEntity album, List<MetadataEntity> existing) {
        Set<String> albumFiles = mediaFileRepository.findByTrackEntity_AlbumEntityId(album.getId()).stream()
                .map(mf -> SourceUris.of(mf.getPath()))
                .collect(Collectors.toSet());
        return existing.stream().allMatch(m -> isFileDerived(m.getSourceUri())
                && !albumFiles.contains(m.getSourceUri()));
    }

    /** A {@code sourceUri} written by this handler: a media file's own path, local or on S3. */
    private static boolean isFileDerived(String sourceUri) {
        return sourceUri != null && (sourceUri.startsWith("file://") || ObjectRef.isS3Uri(sourceUri));
    }

    private UUID correctTrackNumberFromTags(MediaFileEntity mediaFile, TrackEntity currentTrack, Format format) {
        int tagTrackNumber = format != null ? parseTrackNumberFromTag(format) : 0;

        if (tagTrackNumber <= 0 && currentTrack.getNumber() == 0) {
            return assignSequentialTrackNumber(mediaFile, currentTrack);
        }
        if (tagTrackNumber <= 0) return currentTrack.getId();

        int tagDiscNumber = parseDiscNumberFromTag(format);
        // The current track may carry a "disc" that was really the track number ("15-405.flac").
        if (tagDiscNumber <= 0) tagDiscNumber = MusicPathObject.discNumberForTrack(mediaFile.getPath(), tagTrackNumber);
        if (currentTrack.getNumber() == tagTrackNumber && currentTrack.getDiscNumber() == tagDiscNumber) {
            return currentTrack.getId();
        }
        log.info("Correcting track number for {}: {}/{} → {}/{}",
                mediaFile.getPath(), currentTrack.getDiscNumber(), currentTrack.getNumber(),
                tagDiscNumber, tagTrackNumber);
        return reassignTrackNumber(mediaFile, currentTrack, tagTrackNumber, tagDiscNumber);
    }

    private UUID assignSequentialTrackNumber(MediaFileEntity mediaFile, TrackEntity currentTrack) {
        UUID albumId = currentTrack.getAlbumEntity().getId();
        List<MediaFileEntity> albumFiles = mediaFileRepository.findByTrackEntity_AlbumEntityId(albumId);
        albumFiles.sort(Comparator.comparing(MediaFileEntity::getPath));
        int position = -1;
        for (int i = 0; i < albumFiles.size(); i++) {
            if (albumFiles.get(i).getId().equals(mediaFile.getId())) {
                position = i + 1;
                break;
            }
        }
        if (position <= 0) return currentTrack.getId();
        log.info("Assigning sequential track number {} for {}", position, mediaFile.getPath());
        return reassignTrackNumber(mediaFile, currentTrack, position, currentTrack.getDiscNumber());
    }

    private UUID reassignTrackNumber(MediaFileEntity mediaFile, TrackEntity currentTrack, int newNumber, int newDisc) {
        TrackEntity correctTrack = scannerHelperService.getOrCreateTrack(
                currentTrack.getPersonEntity(), currentTrack.getAlbumEntity(), newNumber, newDisc);
        mediaFile.setTrackEntity(correctTrack);
        mediaFileRepository.save(mediaFile);
        if (!mediaFileRepository.existsByTrackEntityId(currentTrack.getId())) {
            trackRepository.delete(currentTrack);
            serverEventService.createSearchDeleteEvent(SearchEntityType.TRACK, currentTrack.getId());
        }
        return correctTrack.getId();
    }

    private static int parseTrackNumberFromTag(Format format) {
        String tag = format.getTag("track");
        if (tag == null) tag = format.getTag("TRACK");
        if (tag == null) tag = format.getTag("tracknumber");
        if (tag == null) tag = format.getTag("TRACKNUMBER");
        return parseTagNumber(tag);
    }

    private static int parseDiscNumberFromTag(Format format) {
        String tag = format.getTag("disc");
        if (tag == null) tag = format.getTag("DISC");
        if (tag == null) tag = format.getTag("discnumber");
        if (tag == null) tag = format.getTag("DISCNUMBER");
        return parseTagNumber(tag);
    }

    private static int parseTagNumber(String tag) {
        if (tag == null || tag.isBlank()) return 0;
        // Handle "N/total" format
        int slash = tag.indexOf('/');
        String value = slash >= 0 ? tag.substring(0, slash).trim() : tag.trim();
        try {
            return Integer.parseInt(value);
        } catch (NumberFormatException _) {
            return 0;
        }
    }

    private String extractTitle(Format format, String path) {
        if (format != null) {
            String title = format.getTag("title");
            if (title == null) title = format.getTag("TITLE");
            if (title != null) return title;
        }
        return titleFromFilename(path);
    }

    private static String extractDescription(Format format) {
        if (format == null) return null;
        String desc = format.getTag("comment");
        return desc != null ? desc : format.getTag("COMMENT");
    }

    private static String extractAlbumTitle(Format format) {
        if (format == null) return null;
        String tag = format.getTag("album");
        if (tag == null) tag = format.getTag("ALBUM");
        return tag != null && !tag.isBlank() ? tag.strip() : null;
    }

    private static LocalDate extractReleaseDate(Format format) {
        if (format == null) return null;
        String tag = format.getTag("date");
        if (tag == null) tag = format.getTag("DATE");
        if (tag == null) tag = format.getTag("year");
        if (tag == null) tag = format.getTag("YEAR");
        if (tag == null || tag.isBlank()) return null;
        tag = tag.strip();
        try {
            return LocalDate.parse(tag);
        } catch (Exception _) {
            // Not a full ISO date; fall back to parsing just the year below.
        }
        try {
            String year = tag.length() >= 4 ? tag.substring(0, 4) : tag;
            return LocalDate.of(Integer.parseInt(year), Month.JANUARY, 1);
        } catch (Exception _) {
            // Tag holds no parseable year; give up and return null.
        }
        return null;
    }

    private static String extractArtistTag(Format format) {
        if (format == null) return null;
        String tag = format.getTag("artist");
        if (tag == null) tag = format.getTag("ARTIST");
        return tag != null && !tag.isBlank() ? tag.strip() : null;
    }

    private static String extractGenreTag(Format format) {
        if (format == null) return null;
        String tag = format.getTag("genre");
        if (tag == null) tag = format.getTag("GENRE");
        return tag != null && !tag.isBlank() ? tag.strip() : null;
    }

    private static String titleFromFilename(String path) {
        String filename = PathStrings.fileName(path);
        if (filename == null) return null;
        // Strip extension
        int dot = filename.lastIndexOf('.');
        if (dot > 0) filename = filename.substring(0, dot);
        // Strip leading track number "01 - " or "1 - "
        filename = filename.replaceFirst("^\\d+\\s*-\\s*", "");
        return filename.isBlank() ? null : filename.strip();
    }

    private void extractEmbeddedCoverArt(CoverOwner owner, String input, boolean hasAttachedPic) {
        if (!hasAttachedPic) return;
        MediaFileEntity mediaFile = owner.mediaFile();
        UUID albumId = owner.albumId();
        UUID bookId = owner.bookId();
        UUID coverOwnerId;
        String coverSubDir;
        if (albumId != null) {
            if (!imageRepository.findByAlbumEntityId(albumId).isEmpty()) return;
            coverOwnerId = albumId;
            coverSubDir = "album-covers";
        } else if (bookId != null) {
            if (!imageRepository.findByBookEntityId(bookId).isEmpty()) return;
            coverOwnerId = bookId;
            coverSubDir = "book-covers";
        } else {
            return;
        }

        DirectoryEntity cacheDir = cacheDirectoryResolver.forThisNodeIfAny().orElse(null);
        if (cacheDir == null) return;
        CacheStore cacheStore = cacheDirectoryResolver.storeFor(cacheDir);

        String storedPath;
        try {
            Path extracted = Files.createTempFile(Paths.get(tmpDir), "cover-", ".jpg");
            audioFileFoundExtractCoverArt.extract(extracted, input, dirOfFFmpeg);
            storedPath = cacheStore.write(String.join("/", coverSubDir, coverOwnerId.toString(), "cover.jpg"), extracted, "image/jpeg");
        } catch (Exception e) {
            log.warn("Failed to extract embedded cover art from {}: {}", mediaFile.getPath(), e.getMessage());
            return;
        }

        messageSender.sendImageFound(ImageFoundData.builder()
                .eventType(EventType.IMAGE_FOUND)
                .directoryEntityId(cacheDir.getId())
                .path(storedPath)
                .imageType(ImageType.COVER)
                .sourceUri(SourceUris.of(mediaFile.getPath()))
                .albumEntityId(albumId)
                .bookEntityId(bookId)
                .build(), cacheDir.getName());
    }

    private void deleteHlsCache(UUID mediaFileId) {
        if (mediaFileId == null) return;
        Path dir = Paths.get(tmpDir, mediaFileId.toString());
        if (!Files.exists(dir)) {
            deleteSharedHlsCache(mediaFileId);
            return;
        }
        try (var walk = Files.walk(dir)) {
            walk.sorted(Comparator.reverseOrder())
                    .forEach(p -> {
                        try {
                            Files.deleteIfExists(p);
                        } catch (IOException e) {
                            log.warn("Could not delete HLS cache file {}: {}", p, e.getMessage());
                        }
                    });
        } catch (IOException e) {
            log.warn("Could not delete HLS cache for {}: {}", mediaFileId, e.getMessage());
        }
        deleteSharedHlsCache(mediaFileId);
    }

    /** The published copy in the cluster-shared tmp store, when there is one: the streams changed, so it is stale too. */
    private void deleteSharedHlsCache(UUID mediaFileId) {
        tmpStoreProvider.shared().ifPresent(store -> {
            try {
                store.deleteAll(mediaFileId);
            } catch (IOException e) {
                log.warn("Could not delete shared HLS cache for {}: {}", mediaFileId, e.getMessage());
            }
        });
    }
}
