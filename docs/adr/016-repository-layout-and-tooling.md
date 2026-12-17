# ADR-016 — Repository layout and tooling

Status: Accepted (2026-12-13)

Karar: repo bir Cargo workspace'idir. Çekirdek bir kütüphane crate'idir; CLI, daemon ve yüzler ince crate'ler olarak üstünde durur. CI üç işletim sisteminde çalışır.

**Context.** v1 macOS, Windows ve Linux'u destekler (ADR-014). Tek çekirdeğin üstünde üç ince yüz durur. Laz kodu inceleyecek ve Rust'a yeni; sınırların dosya düzeyinde görünür olması ve çekirdeğin IO'dan ayrı test edilebilmesi gerekir.

**Decision.**

```text
thymbra/
├── Cargo.toml              # [workspace], ortak sürüm ve lint ayarları
├── rust-toolchain.toml     # sabitlenmiş stable sürüm
├── crates/
│   ├── thymbra-core/       # lib: formatlar, doğrulama, state machine, scheduler, plugin runner
│   ├── thymbra-faces/      # lib: MCP, local HTTP + SSE, daemon IPC (ADR-017)
│   └── thymbra/            # bin `thymbra`: CLI komutları ve daemon
├── app/                    # Tauri UI (sonraki aşama, uygulama sırası 9)
├── docs/
└── spikes/                 # atılık kod, workspace'e dahil değil
```

- `thymbra-core` saati, dosya sistemini ve süreç başlatmayı trait arkasında soyutlar. Testler fake clock ve geçici klasörle çalışır (ADR-001).
- `thymbra-core` hiçbir ağ yüzü bilmez. Yüzler yalnızca çekirdeğin public API'sini çağırır; böylece üç yüzün aynı kuralları uyguladığı yapı gereği garanti olur.
- Crate sayısı bilinçli olarak küçük tutulur. Bir modül büyüdükçe ayrı crate'e ayırmak sonradan kolaydır; erken bölmek bakım yükü getirir.
- Rust edition 2024. MSRV, `rust-toolchain.toml`'da sabitlenen stable sürümdür ve bilinçli olarak yükseltilir. Alt sınır 1.89'dur: workspace kilidi `std::fs::File::try_lock` kullanır (ADR-017) ve `serde-saphyr` 1.89 ister (ADR-013); `cel` 1.86, `rmcp` 1.88 ister.
- CI (GitHub Actions): `ubuntu-latest`, `macos-latest`, `windows-latest` üzerinde `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`. `spikes/` ana CI'ın dışındadır. Tek istisna, spike'ları üç işletim sisteminde doğrulamak için eklenen geçici `.github/workflows/spike-ipc.yml` ve `spike-rmcp.yml`; çekirdeğin kendi CI'ı kurulunca silinir.
- Lisans: Apache-2.0 (`LICENSE`, telif satırı `NOTICE` içinde). Her crate'in `Cargo.toml`'unda `license = "Apache-2.0"` yazar; workspace'te bir kez tanımlanıp `license.workspace = true` ile miras alınır. Önceki lisans MIT idi, 2026-12-13'te Apache-2.0 olarak değiştirildi: Apache-2.0, MIT'in izinlerine ek olarak açık bir patent lisansı ve katkıların aynı lisansla gelmesi kuralını getirir.

**Consequences.**

- Uygulama sırası 1–3 yalnızca `thymbra-core`'a dokunur. Sıra 4 (CLI ve daemon) `thymbra` crate'ini ve `thymbra-faces` içindeki IPC katmanını (ADR-017) getirir. MCP ve local HTTP yüzleri sıra 7–8'de eklenir.
- Windows CI ilk günden çalıştığı için yol, satır sonu ve süreç farkları erken yakalanır.

**Uygulama notu (2026-12-17, adım 9).** CI'a ARM64 runner'ları eklendi: `ubuntu-24.04-arm` ve `windows-11-arm`. `macos-latest` zaten ARM64'tür. Intel macOS (`macos-15-intel`) test edilmez. Repo private olduğu için dakikalar hesabın aylık hakkından düşer; iki runner her PR'a yaklaşık 0,13 $ ekler.

**Uygulama notu (2026-12-17, adım 9a).** Masaüstü uygulaması (Tauri v2) `ui/` klasöründe, Cargo workspace'inin dışında durur. Kök `Cargo.toml` onu `exclude` eder (adım 9b).
- Uygulamanın Rust tarafı `thymbra-core`'a bağlı değildir. Böylece çekirdeğin `cargo test --workspace`'i Tauri'yi derlemez.
- Arayüzün CI işi beş platformun hepsinde çalışır: `tsc --noEmit`, `node --test`, ve `ui/src-tauri` için `cargo clippy` ile `cargo test`.
- Node yalnızca bu denetimler için kullanılır; uygulamayı derlemek Node gerektirmez.
