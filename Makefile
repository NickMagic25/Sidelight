# Sidelight's packages: `make macos|linux|windows`, then `make install` on Linux. BUILDING.md has the details.
#
#   PROFILE  debug (the default) or release
#   SUFFIX   the downloads' ending, <system>-<architecture> unless given
#   macOS:   BUNDLE=1 also makes dist/Sidelight.app; BIN1 and BIN2 join two built programs into one universal file
#            (the release workflow's slices); SIGN_IDENTITY signs with that identity, ad hoc without it
#   Linux:   APPIMAGE=1 also makes an AppImage
#   Windows: NSIS=1 also makes the installer

APP_ID := io.github.second-light.Sidelight
UNAME := $(shell uname -s 2>/dev/null)
ifeq ($(OS),Windows_NT)
SYSTEM := windows
ARCH ?= x86_64
else ifeq ($(UNAME),Darwin)
SYSTEM := macos
ARCH ?= $(shell uname -m)
else
SYSTEM := linux
ARCH ?= $(shell uname -m)
endif

PROFILE ?= debug
PREFIX ?= /usr/local
SUFFIX ?= $(SYSTEM)-$(ARCH)
BUNDLE ?= 0
APPIMAGE ?= 0
NSIS ?= 0
SIGN_IDENTITY ?=
BIN1 ?=
BIN2 ?=

HELPER := tools/sidelight-tailnet
APP := dist/Sidelight.app
OUT := $(or $(CARGO_TARGET_DIR),target)/$(PROFILE)
CARGO_BUILD := cargo build --profile $(if $(filter debug,$(PROFILE)),dev,$(PROFILE))
APPDIR := /tmp/Sidelight.AppDir
# linuxdeploy and the AppImage's runtime: fixed releases, each checked against its SHA-256 before use.
LINUXDEPLOY := https://github.com/linuxdeploy/linuxdeploy/releases/download/1-alpha-20251107-1/linuxdeploy-$(ARCH).AppImage
LINUXDEPLOY_SHA256_x86_64 := c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d
LINUXDEPLOY_SHA256_aarch64 := 620095110d693282b8ebeb244a95b5e911cf8f65f76c88b4b47d16ae6346fcff
RUNTIME := https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-$(ARCH)
RUNTIME_SHA256_x86_64 := 2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
RUNTIME_SHA256_aarch64 := 00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444
# The workspace's version, for the Mac bundle and the installer.
VERSION = $$(sed -nE '/^\[workspace.package\]/,/^\[/s/^version *= *"(.*)"/\1/p' Cargo.toml)

.PHONY: clean macos linux windows install

clean:
	rm -rf dist build

macos:
	mkdir -p dist
ifneq ($(and $(BIN1),$(BIN2)),)
# Programs passed between GitHub's machines arrive without the mark that lets them run: given back here.
	lipo -create -output "dist/$$(basename "$(BIN1)" | sed 's/-macos-.*//')-$(SUFFIX)" "$(BIN1)" "$(BIN2)"
	chmod 755 "dist/$$(basename "$(BIN1)" | sed 's/-macos-.*//')-$(SUFFIX)"
else
	$(CARGO_BUILD) -p sidelight
	$(CARGO_BUILD) -p sidelight-cli
	cp $(OUT)/sidelight dist/sidelight-$(SUFFIX)
	cp $(OUT)/sidelight-cli dist/sidelight-cli-$(SUFFIX)
endif
ifeq ($(BUNDLE),1)
	rsync -a --delete --delete-excluded --exclude .keep package/macos/Sidelight.app/ $(APP)/
	vtool $$(lipo -archs dist/sidelight-$(SUFFIX) | sed 's/[^ ]*/-arch &/g') -set-build-version 1 10.12 26.0 \
		-output dist/sidelight-$(SUFFIX) dist/sidelight-$(SUFFIX)
	cp dist/sidelight-$(SUFFIX) $(APP)/Contents/MacOS/Sidelight
	strip $(APP)/Contents/MacOS/Sidelight
	plutil -replace CFBundleShortVersionString -string "$(VERSION)" $(APP)/Contents/Info.plist
	plutil -replace CFBundleVersion -string "$(VERSION)" $(APP)/Contents/Info.plist
	$(HELPER)/build.sh $(if $(BIN2),mac-universal,mac)
	cp $(HELPER)/build/sidelight-tailnet $(APP)/Contents/MacOS/
	codesign --force $(if $(SIGN_IDENTITY),--options runtime --timestamp=none,) --sign "$(or $(SIGN_IDENTITY),-)" \
		$(APP)/Contents/MacOS/sidelight-tailnet
	codesign --force $(if $(SIGN_IDENTITY),--options runtime --timestamp=none \
		--entitlements package/macos/Sidelight.entitlements,) --sign "$(or $(SIGN_IDENTITY),-)" $(APP)
	codesign --verify --deep --strict $(APP)
endif

linux:
	$(CARGO_BUILD) --bins --workspace
	$(HELPER)/build.sh linux$(if $(filter aarch64 arm64,$(ARCH)),-arm64)
	mkdir -p dist
	cp $(OUT)/sidelight dist/Sidelight-$(SUFFIX)
	cp $(OUT)/sidelight-cli dist/sidelight-cli-$(SUFFIX)
	install -m755 $(HELPER)/build/sidelight-tailnet dist/
	strip dist/Sidelight-$(SUFFIX)
ifeq ($(APPIMAGE),1)
	$(MAKE) install PREFIX=$(APPDIR)/usr APPDIR_ONLY=1
# GTK 3's settings descriptions, which the bundled GTK's file picker needs, for systems without GTK 3
# (apps/sidelight/src/picker.rs adds them only there).
	install -d $(APPDIR)/usr/share/glib-2.0/schemas
	cp /usr/share/glib-2.0/schemas/org.gtk.Settings.*.gschema.xml $(APPDIR)/usr/share/glib-2.0/schemas/
	glib-compile-schemas --strict $(APPDIR)/usr/share/glib-2.0/schemas
	wget -q -O /tmp/linuxdeploy.appimage $(LINUXDEPLOY)
	wget -q -O /tmp/appimage-runtime $(RUNTIME)
	printf '%s  %s\n' $(LINUXDEPLOY_SHA256_$(ARCH)) /tmp/linuxdeploy.appimage \
		$(RUNTIME_SHA256_$(ARCH)) /tmp/appimage-runtime | sha256sum --check --strict -
	chmod +x /tmp/linuxdeploy.appimage
	set -f; LDAI_RUNTIME_FILE=/tmp/appimage-runtime NO_STRIP=true /tmp/linuxdeploy.appimage \
		--appimage-extract-and-run --appdir $(APPDIR) \
		--executable $(OUT)/sidelight --desktop-file package/linux/$(APP_ID).desktop \
		$$(tools/appimage-libraries.sh $(ARCH)) --output appimage
	mv Sidelight-$(ARCH).AppImage dist/Sidelight-$(SUFFIX).appimage
	rm -rf /tmp/linuxdeploy.appimage /tmp/appimage-runtime $(APPDIR)
endif

windows:
	$(CARGO_BUILD) --bins --workspace
	mkdir -p dist
	cd $(HELPER) && go build -trimpath -tags "$$(sed -n 's/^TAGS=//p' build.sh)" -ldflags "-s -w" \
		-o build/sidelight-tailnet.exe .
	cp $(OUT)/sidelight.exe dist/Sidelight-$(SUFFIX)-portable.exe
	cp $(OUT)/sidelight-cli.exe dist/sidelight-cli-$(SUFFIX).exe
	cp $(HELPER)/build/sidelight-tailnet.exe dist/
ifeq ($(NSIS),1)
	mkdir -p dist/nsis
	cp package/windows/* $(HELPER)/build/sidelight-tailnet.exe dist/nsis/
	cp $(OUT)/sidelight.exe dist/nsis/Sidelight.exe
	makensis -DAPPVERSION=$(VERSION) dist/nsis/installer.nsi
	mv dist/nsis/installer.exe dist/Sidelight-$(SUFFIX)-setup.exe
endif

# Linux only. APPDIR_ONLY=1 (the AppImage's folder) leaves the programs out: linuxdeploy adds the app itself.
install:
ifeq ($(SYSTEM),linux)
ifneq ($(APPDIR_ONLY),1)
	install -Dm755 $(OUT)/sidelight $(PREFIX)/bin/sidelight
	install -Dm755 $(OUT)/sidelight-cli $(PREFIX)/bin/sidelight-cli
endif
	install -Dm755 -t $(PREFIX)/bin $(HELPER)/build/sidelight-tailnet
	install -Dm644 package/linux/$(APP_ID).desktop $(PREFIX)/share/applications/$(APP_ID).desktop
	install -Dm644 -t $(PREFIX)/share/metainfo package/linux/$(APP_ID).metainfo.xml
	for size in 16 32 48 64 128 256 512; do \
		install -Dm644 package/linux/icons/hicolor/$${size}x$${size}/apps/$(APP_ID).png \
			$(PREFIX)/share/icons/hicolor/$${size}x$${size}/apps/$(APP_ID).png; \
	done
endif
