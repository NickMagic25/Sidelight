#!/bin/zsh
# How the signing test's inputs were made (macOS with Xcode). Kept for the record: running it again makes a new key,
# certificate and profile, so the recorded signatures (expected-*.txt) would no longer match.
#   make-fixtures.sh <folder>
# Everything here is made up: the certificate is self-signed and the profile is signed by it, not by Apple.
set -euo pipefail
out=${1:?folder}; here=${0:A:h}; tmp=$(mktemp -d)
app=$tmp/Payload/UpdateTest.app
mkdir -p $app $out

# The test app: one program, its note, and a 1 MB file that never changes between versions.
xcrun -sdk iphoneos clang -arch arm64 -fobjc-arc -miphoneos-version-min=15.0 -framework UIKit -o $app/UpdateTest \
  $here/UpdateTest.m
print -rn -- first > $app/note.txt
perl -e 'print pack("N", $_) for 1..262144' > $app/same.bin
cat > $app/Info.plist <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>io.github.second-light.UpdateTest</string>
<key>CFBundleName</key><string>UpdateTest</string>
<key>CFBundleDisplayName</key><string>UpdateTest</string>
<key>CFBundleExecutable</key><string>UpdateTest</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundleShortVersionString</key><string>1.0</string>
<key>CFBundleSupportedPlatforms</key><array><string>iPhoneOS</string></array>
<key>MinimumOSVersion</key><string>15.0</string>
<key>UIDeviceFamily</key><array><integer>1</integer><integer>2</integer></array>
<key>UILaunchScreen</key><dict/>
<key>UIApplicationSceneManifest</key><dict>
  <key>UIApplicationSupportsMultipleScenes</key><false/>
  <key>UISceneConfigurations</key><dict><key>UIWindowSceneSessionRoleApplication</key><array><dict>
    <key>UISceneConfigurationName</key><string>Default</string>
    <key>UISceneDelegateClassName</key><string>Scene</string>
  </dict></array></dict>
</dict>
<key>UIRequiredDeviceCapabilities</key><array><string>arm64</string></array>
</dict></plist>
PLIST
(cd $tmp && zip -qr -X $out/UpdateTest.ipa Payload)

# The tweak.
xcrun -sdk iphoneos clang -arch arm64 -miphoneos-version-min=15.0 -dynamiclib -install_name @rpath/Tweak.dylib \
  -o $out/Tweak.dylib $here/Tweak.c

# A made-up development certificate (team ABCDE12345) and its key, in one PEM file.
openssl req -x509 -newkey rsa:2048 -nodes -days 36500 -sha256 -keyout $tmp/key.pem -out $tmp/cert.pem \
  -subj "/UID=ABCDE12345/CN=Apple Development: Test Person (FGHIJ67890)/OU=ABCDE12345/O=Test Team/C=GB"
openssl pkcs8 -topk8 -nocrypt -in $tmp/key.pem -out $tmp/key8.pem
cat $tmp/cert.pem $tmp/key8.pem > $out/identity.pem

# A made-up development profile for every app of the team, signed by that certificate.
cert=$(openssl x509 -in $tmp/cert.pem -outform DER | base64)
cat > $tmp/profile.plist <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>AppIDName</key>
	<string>Test Wildcard</string>
	<key>ApplicationIdentifierPrefix</key>
	<array><string>ABCDE12345</string></array>
	<key>CreationDate</key>
	<date>2026-01-01T00:00:00Z</date>
	<key>Platform</key>
	<array><string>iOS</string></array>
	<key>IsXcodeManaged</key>
	<false/>
	<key>DeveloperCertificates</key>
	<array><data>$cert</data></array>
	<key>Entitlements</key>
	<dict>
		<key>application-identifier</key>
		<string>ABCDE12345.*</string>
		<key>keychain-access-groups</key>
		<array><string>ABCDE12345.*</string></array>
		<key>get-task-allow</key>
		<true/>
		<key>com.apple.developer.team-identifier</key>
		<string>ABCDE12345</string>
	</dict>
	<key>ExpirationDate</key>
	<date>2099-12-31T00:00:00Z</date>
	<key>Name</key>
	<string>Test Profile</string>
	<key>ProvisionedDevices</key>
	<array>
		<string>00008000-0000000000000001</string>
		<string>00008000-0000000000000002</string>
	</array>
	<key>TeamIdentifier</key>
	<array><string>ABCDE12345</string></array>
	<key>TeamName</key>
	<string>Test Team</string>
	<key>TimeToLive</key>
	<integer>27028</integer>
	<key>UUID</key>
	<string>00000000-0000-4000-8000-000000000001</string>
	<key>Version</key>
	<integer>1</integer>
</dict>
</plist>
PLIST
openssl smime -sign -binary -nodetach -outform DER -in $tmp/profile.plist -signer $tmp/cert.pem -inkey $tmp/key.pem \
  -out $out/profile.mobileprovision
rm -rf $tmp

# The identity as .p12 files in the old style (macOS's own openssl): RC2 and 3DES, with the password "pw" and with none.
for file password in old-style pw old-style-no-password ""; do
  /usr/bin/openssl pkcs12 -export -in $out/identity.pem -passout pass:$password -certpbe PBE-SHA1-RC2-40 \
    -keypbe PBE-SHA1-3DES -out $out/$file.p12
done
