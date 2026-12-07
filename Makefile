.DEFAULT_GOAL := vpk
.PHONY: fonts plugin vpk ftp eboot upload-vpk run-vita vpk2 vitagl-nosplash
# Without this the build never sees SERVER_URL and silently falls back to the
# default catalog url baked into the source.
-include .env
export SERVER_URL SERVER_URL_FALLBACK
RUSTFLAGS ?= -A internal_features
# vitaForge's renderer is validated against the stock VitaSDK libvitaGL. The SDK
# copy is shared with other projects and may be rebuilt with other flags or from
# upstream HEAD (that left Vita3K drawing nothing), so link a pinned copy when
# one is present: cp <stock libvitaGL.a> vendor/vitagl-stock/
VITAGL_STOCK := $(CURDIR)/vendor/vitagl-stock
ifneq ($(wildcard $(VITAGL_STOCK)/libvitaGL.a),)
RUSTFLAGS += -L native=$(VITAGL_STOCK)
endif
CARGO_VITA ?= cargo +nightly vita
VPK := target/armv7-sony-vita-newlibeabihf/release/vitaforge.vpk
VITA_UPLOAD_DIR ?= ux0:/data/
VPK_NAME := vitaforge.vpk
FTP_PORT ?= 1337
# Optional: rebuild system libvitaGL without splash (SRB2Kart vitagl-modern recipe).
# App already stubs splash symbols; this is for a proper SDK-wide install.
VITAGL_SRC ?= $(CURDIR)/vendor/vitaGL
vitagl-nosplash:
	@test -d "$(VITAGL_SRC)" || (echo "Clone vitaGL to $(VITAGL_SRC) first"; exit 1)
	$(MAKE) -C "$(VITAGL_SRC)" clean
	$(MAKE) -C "$(VITAGL_SRC)" HAVE_SBRK=1 NO_SPLASHSCREEN=1 -j$$(sysctl -n hw.ncpu 2>/dev/null || echo 4)
	$(MAKE) -C "$(VITAGL_SRC)" HAVE_SBRK=1 NO_SPLASHSCREEN=1 install
# --- Experimento: UI nativa alternativa con PocketJS (pocketjs.dev) ---
# Genera un VPK totalmente separado (title_id propio, autogenerado por su
# propio toolchain) desde experiments/pocketjs-ui/ — nunca toca $(VPK) ni
POCKETJS_DIR := experiments/pocketjs-ui
POCKETJS_APP ?= hero
VITASDK ?= /usr/local/vitasdk
vpk2:
	cd $(POCKETJS_DIR) && VITASDK="$(VITASDK)" PATH="$(VITASDK)/bin:$$PATH" bun run vita $(POCKETJS_APP) --release
	@ls -lh $(POCKETJS_DIR)/dist/vita/$(POCKETJS_APP)-main.vpk
# SST is Sony's: unpacked from a local zip into the ignored static/fonts, never committed.
fonts:
	@if [ -f assets/fonts/sst.zip ]; then unzip -oq assets/fonts/sst.zip SSTRg.TTF SSTLight.TTF -d static/fonts; fi
plugin:
	PATH="$(VITASDK)/bin:$$PATH" plugin/build.sh
	mkdir -p static/plugins
	cp target/plugin/vitaforge_bg.suprx static/plugins/vitaforge_bg.suprx
	PATH="$(VITASDK)/bin:$$PATH" sh plugin/icon/build.sh
	cp target/plugin/icon/vitaforge_icon.suprx static/plugins/vitaforge_icon.suprx
vpk: fonts plugin
	RUSTFLAGS="$(RUSTFLAGS)" $(CARGO_VITA) build vpk --release
ftp: vpk
ifndef VITA_IP
	$(error Usage: make ftp VITA_IP=192.168.0.108)
endif
	curl -S --progress-bar --connect-timeout 15 --max-time 900 -T $(VPK) \
		"ftp://$(VITA_IP):$(FTP_PORT)/$(VITA_UPLOAD_DIR)$(VPK_NAME)"
	@echo "Now install ux0:/data/$(VPK_NAME) from VitaShell - copying the file does not install it."
eboot:
	RUSTFLAGS="$(RUSTFLAGS)" $(CARGO_VITA) build eboot --release

upload-vpk: vpk
ifndef VITA_IP
	$(error Usage: make upload-vpk VITA_IP=192.168.0.103)
endif
	$(CARGO_VITA) upload --vita-ip $(VITA_IP) --source $(VPK) --destination $(VITA_UPLOAD_DIR)
run-vita:
ifndef VITA_IP
	$(error Usage: make run-vita VITA_IP=192.168.0.103)
endif
	RUSTFLAGS="$(RUSTFLAGS)" $(CARGO_VITA) build eboot --update --run --vita-ip $(VITA_IP) -- --release
