#!/usr/bin/env bash
set -euo pipefail

export CARGO_TARGET_DIR="$PWD/target"
export MACOSX_DEPLOYMENT_TARGET=12.0
export IPHONEOS_DEPLOYMENT_TARGET=15.0
lib=libmidnight_dimsum_ios.a
bundle=CMidnightDimsum.xcframework
build=(cargo build --locked --release -p midnight-dimsum-ios)
"${build[@]}"
stage=$(mktemp -d "$CARGO_TARGET_DIR/ios.XXXXXX")
trap 'rm -rf "$stage"' EXIT
headers="$PWD/ios/include"
host="$CARGO_TARGET_DIR/release/$lib"

if [[ ${1:-} == test ]]; then
    xcodebuild -create-xcframework -library "$host" -headers "$headers" -output "$stage/$bundle"
    cp -R ios/Package.swift ios/Sources ios/Tests "$stage/"
    cargo run --locked --release -p midnight-dimsum-ios --example reference -- "$stage"
    DIMSUM_REFERENCE="$stage" swift test --package-path "$stage"
    exit 0
fi

"${build[@]}" --target aarch64-apple-ios --target aarch64-apple-ios-sim
simulator="$CARGO_TARGET_DIR/aarch64-apple-ios-sim/release/$lib"
if [[ ${IOS_INTEL_SIM:-0} == 1 ]]; then
    "${build[@]}" --target x86_64-apple-ios
    xcrun lipo -create "$simulator" "$CARGO_TARGET_DIR/x86_64-apple-ios/release/$lib" \
        -output "$stage/$lib"
    simulator="$stage/$lib"
fi
xcodebuild -create-xcframework \
    -library "$host" -headers "$headers" \
    -library "$CARGO_TARGET_DIR/aarch64-apple-ios/release/$lib" -headers "$headers" \
    -library "$simulator" -headers "$headers" \
    -output "$stage/$bundle"
rm -rf "ios/$bundle"
mv "$stage/$bundle" ios/
