#!/usr/bin/env bash
# Runs the Kotlin scenario without Gradle or Maven: compiles with the Kotlin
# compiler Gradle ships with, against a JNA jar you point at.
#   JNA_JAR=/path/jna.jar HOMESTEAD_TEST_HUB=… HOMESTEAD_TEST_ADMIN=… HOMESTEAD_TEST_MEMBER=… ./run-check.sh
set -euo pipefail
cd "$(dirname "$0")"
gradle_lib="${GRADLE_LIB:-$(dirname "$(readlink -f "$(command -v gradle)")")/../lib}"
cp="$(ls "$gradle_lib"/kotlin-compiler-embeddable-*.jar "$gradle_lib"/kotlin-stdlib-*.jar "$gradle_lib"/kotlin-script-runtime-*.jar "$gradle_lib"/kotlin-reflect-*.jar "$gradle_lib"/kotlin-daemon-embeddable-*.jar "$gradle_lib"/trove4j-*.jar "$gradle_lib"/annotations-*.jar "$gradle_lib"/kotlinx-coroutines-core-jvm-*.jar | tr '\n' ':')"
stdlib="$(ls "$gradle_lib"/kotlin-stdlib-*.jar | head -1)"
out="$(mktemp -d)"
java -cp "$cp" org.jetbrains.kotlin.cli.jvm.K2JVMCompiler -no-stdlib -no-reflect -cp "$JNA_JAR:$stdlib" -d "$out" \
  src/main/kotlin src/test/kotlin/Scenario.kt src/test/kotlin/Check.kt
java -Djna.library.path="$(pwd)/../../target/debug" -cp "$out:$JNA_JAR:$stdlib" CheckKt
