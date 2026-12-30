# The server of this checkout, to run the contract suite against: its jar on top of the published
# image, which has the FFmpeg and the photo tools a release ships with. (The Dockerfile in the root
# cannot be used for it: its build needs the credentials of GitHub Packages.)
#   contract/run.py build
ARG BASE=ghcr.io/ister-app/server:latest
FROM ${BASE}
# The JVM reads file names in the encoding of the locale; without one a name with an accent is lost.
ENV LANG=C.UTF-8
USER root
RUN dnf install -y java-25-openjdk-headless && dnf clean all
COPY server.jar /home/app/server.jar
USER 1000:1000
ENTRYPOINT ["java", "-jar", "/home/app/server.jar"]
