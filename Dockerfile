FROM gradle:jdk25 AS builder
WORKDIR /home/app
COPY . .
RUN ./gradlew bootJar

# Fedora, like Dockerfile.native: both images must ship the same FFmpeg. Passes that begin
# halfway a file (resume, far seeks) depend on how FFmpeg 9 numbers its timestamps; the server
# refuses to start on an older one.
FROM fedora:45
WORKDIR /home/app
EXPOSE 8080
RUN dnf install -y \
    https://mirrors.rpmfusion.org/free/fedora/rpmfusion-free-release-$(rpm -E %fedora).noarch.rpm \
    https://mirrors.rpmfusion.org/nonfree/fedora/rpmfusion-nonfree-release-$(rpm -E %fedora).noarch.rpm \
    && dnf install -y \
    java-25-openjdk-headless \
    mkvtoolnix \
    ffmpeg \
    fontconfig \
    google-noto-sans-vf-fonts \
    vips-tools \
    vips-heif \
    libheif-freeworld \
    LibRaw \
    perl-Image-ExifTool \
    mesa-va-drivers-freeworld \
    libva \
    libva-intel-driver \
    intel-media-driver \
    && dnf clean all
# Runs as UID/GID 1000, not root (same user as Dockerfile.native). /cache and /tmp/ister are
# the default mount points (docker-compose.yml), created here so a named volume starts
# out owned by that user. A bind mount keeps the owner it has on the host: chown it to 1000.
RUN useradd --uid 1000 --user-group --home-dir /home/app --no-create-home ister \
    && mkdir -p /cache /tmp/ister \
    && chown ister:ister /home/app /cache /tmp/ister
COPY --from=builder /home/app/server/build/libs/server-*.jar /home/app/server.jar
# The JVM reads file names in the encoding of the locale: without one it cannot open a file with
# an accent in its name. (The native image does not need this.)
ENV LANG=C.UTF-8
USER 1000:1000
CMD ["java", "-jar", "/home/app/server.jar"]
