#!/bin/sh
# Builds FlyExplorer.app and a .dmg holding it, in dist/.
# The app is signed with a code-signing certificate, so every build has the
# same identity and macOS keeps the folder access (Downloads, Desktop,
# Documents...) granted to earlier builds. FLYEXPLORER_SIGN_ID names the
# certificate (or its SHA-1); "-" signs ad hoc. Unset, the keychain's
# "Local Self-Signed" certificate is used if there is one, else the app is
# signed ad hoc and macOS asks for folder access again after each update.
set -eu

cd "$(dirname "$0")/.."
NAME=FlyExplorer
BIN=flyexplorer
VERSION=$(sed -n 's/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -n 1)
ARCH=$(uname -m)
DIST=dist
APP="$DIST/$NAME.app"

cargo build --release

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "target/release/$BIN" "$APP/Contents/MacOS/$BIN"
cp "assets/AppIcon.icns" "$APP/Contents/Resources/AppIcon.icns"

cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>en</string>
	<key>CFBundleDocumentTypes</key>
	<array>
		<dict>
			<key>CFBundleTypeName</key>
			<string>Folder</string>
			<key>CFBundleTypeRole</key>
			<string>Viewer</string>
			<key>LSHandlerRank</key>
			<string>Alternate</string>
			<key>LSItemContentTypes</key>
			<array>
				<string>public.folder</string>
			</array>
		</dict>
	</array>
	<key>CFBundleDisplayName</key>
	<string>$NAME</string>
	<key>CFBundleExecutable</key>
	<string>$BIN</string>
	<key>CFBundleIconFile</key>
	<string>AppIcon</string>
	<key>CFBundleIdentifier</key>
	<string>dev.flyexplorer.FlyExplorer</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>$NAME</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>$VERSION</string>
	<key>CFBundleVersion</key>
	<string>$VERSION</string>
	<key>LSApplicationCategoryType</key>
	<string>public.app-category.utilities</string>
	<key>LSMinimumSystemVersion</key>
	<string>11.0</string>
	<key>NSAppleEventsUsageDescription</key>
	<string>FlyExplorer asks Finder for Get Info windows and opens folders in your terminal app.</string>
	<key>NSBonjourServices</key>
	<array>
		<string>_smb._tcp</string>
		<string>_sftp-ssh._tcp</string>
		<string>_webdavs._tcp</string>
		<string>_webdav._tcp</string>
		<string>_ftp._tcp</string>
	</array>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSLocalNetworkUsageDescription</key>
	<string>FlyExplorer finds computers on your network that share files, and connects to your servers.</string>
</dict>
</plist>
EOF

DEFAULT_SIGN_ID="Local Self-Signed"
if [ -n "${FLYEXPLORER_SIGN_ID:-}" ]; then
	codesign --force --deep --sign "$FLYEXPLORER_SIGN_ID" "$APP"
elif security find-identity -v -p codesigning | grep -qF "\"$DEFAULT_SIGN_ID\""; then
	codesign --force --deep --sign "$DEFAULT_SIGN_ID" "$APP"
else
	echo "warning: no \"$DEFAULT_SIGN_ID\" certificate; signing ad hoc (macOS will ask for folder access again after this update)" >&2
	codesign --force --deep --sign - "$APP"
fi
codesign --verify --deep --strict "$APP"

DMG="$DIST/$NAME-$VERSION-$ARCH.dmg"
STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
rm -f "$DMG"
hdiutil create -quiet -volname "$NAME" -srcfolder "$STAGE" -ov -format UDZO "$DMG"

echo "$APP"
echo "$DMG"
