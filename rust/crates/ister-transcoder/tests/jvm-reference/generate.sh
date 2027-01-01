#!/usr/bin/env bash
# Writes reference.tsv: what the JVM server answers for the inputs in Ref.java and
# RefBitmap.java. The crate's test `this_crate_answers_as_the_jvm_did` asks the same of the
# Rust code. Run it again when a class it asks changes, and commit the result.
#
# Needs the compiled classes of the server (from the repository root:
# ./gradlew :transcoder:testClasses) and the JDK Gradle builds with.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../../../../.." && pwd)"
java_home="$(sed -n 's/^org.gradle.java.home=//p' "$root/gradle.properties")"
java_home="${java_home:-${JAVA_HOME:?no JDK: set JAVA_HOME}}"
jars="${GRADLE_USER_HOME:-$HOME/.gradle}/caches/modules-2/files-2.1"

classpath=""
for module in transcoder/build/classes/java/main transcoder/build/classes/java/test \
        core/build/classes/java/main database/build/classes/java/main; do
    [ -d "$root/$module" ] || { echo "missing $root/$module: run ./gradlew :transcoder:testClasses" >&2; exit 1; }
    classpath="$classpath:$root/$module"
done
for jar in jakarta.persistence-api jaffree spring-context spring-core spring-beans spring-data-commons \
        spring-data-jpa slf4j-api hibernate-core; do
    found="$(find "$jars" -name "$jar-[0-9]*.jar" ! -name '*sources*' | sort -V | tail -1)"
    [ -n "$found" ] || { echo "no $jar jar under $jars" >&2; exit 1; }
    classpath="$classpath:$found"
done

out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT
"$java_home/bin/javac" -nowarn -proc:none -cp "$classpath" -d "$out" "$here/Ref.java" "$here/RefBitmap.java"
"$java_home/bin/java" -cp "$out$classpath" app.ister.transcoder.Ref "$here/reference.tsv" 2> /dev/null
echo "wrote $(wc -l < "$here/reference.tsv") lines to $here/reference.tsv"
