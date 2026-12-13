# ADR-017 — Daemon IPC

Status: Accepted (2026-12-13)

Karar: CLI komutları ve `thymbra mcp` süreci, çalışan daemon'a işletim sisteminin yerel IPC kanalıyla bağlanır: Unix'te socket dosyası, Windows'ta named pipe. Local HTTP yalnızca UI içindir.

**Context.** Daemon workspace kilidini tutar ve log'ların tek yazarıdır (ADR-007). `thymbra complete …` gibi CLI komutları ve agent istemcisinin başlattığı `thymbra mcp` süreci kısa ömürlü, ayrı süreçlerdir; işi daemon'a iletmeleri gerekir.

**Options.**

- A) Her şey local HTTP üzerinden: tek yol, ama her komut token okur, daemon boyunca açık bir port kalır, tarayıcıdan erişim riski Host/Origin kontrollerine bağlıdır ve port çakışması daemon'u bulunamaz yapar.
- B) İşletim sisteminin IPC kanalı: erişimi işletim sistemi kısıtlar, token ve port yoktur, kanal workspace'ten bulunur. Bedeli ikinci bir bağlantı katmanıdır.

**Decision.** B.

- **Unix (macOS, Linux):** socket `.thymbra/daemon.sock`, izin `0600`, daemon oluşturur ve kapanırken siler. Socket yolu işletim sistemi sınırını (macOS'ta ~104 bayt) aşarsa socket `$XDG_RUNTIME_DIR/thymbra/`, yoksa `/tmp/thymbra-<uid>/` (klasör `0700`) altına workspace yolunun hash'iyle açılır; gerçek yol `.thymbra/daemon.json` dosyasına yazılır.
- **Windows:** named pipe `\\.\pipe\thymbra-<workspace yolunun hash'i>`. Pipe'ın ACL'i yalnızca daemon'u çalıştıran kullanıcıya izin verir.
- **Protokol:** satır başına bir mesaj, JSON-RPC 2.0. MCP ile aynı çerçeve olduğu için aynı serde tipleri ve test araçları kullanılır. İlk mesaj bir el sıkışmadır: istemci ve daemon sürüm bildirir. Sürümler uyuşmazsa istemci açık bir hata verir ("daemon'u yeniden başlatın"); sessizce devam etmez.
- **Metotlar** çekirdeğin public API'sini birebir yansıtır (`docs/spec/interfaces.md`). `thymbra show --follow` ve `thymbra mcp` için event aboneliği vardır: daemon aynı event'leri SSE'ye ve IPC aboneliğine yollar.
- **Workspace bulma:** `--workspace <dir>`, yoksa `THYMBRA_WORKSPACE`, yoksa geçerli klasörden yukarı doğru ilk `thymbra.toml` (Cargo'nun `Cargo.toml` aramasına benzer).
- **Bayat socket:** bağlantı başarısızsa ve workspace kilidi boşsa socket bayattır; istemci siler. Kilit doluysa ama bağlantı kurulamıyorsa istemci açık bir hata verir, hiçbir şeyi silmez.
- **`thymbra mcp`:** stdio'da MCP konuşan, IPC'de daemon'a bağlanan ince bir çevirmendir. Kendi state'i yoktur. İnsan kararları (onay, ret, insan adımını tamamlama, yarım adımı çözme) MCP'ye açılmaz (`docs/spec/interfaces.md`).
- **Local HTTP** UI için kalır: loopback, token, Host/Origin kontrolü ve SSE (ADR-004, ADR-010).
- Rust tarafında her iki işletim sistemi ailesini tek API'de toplayan bir crate (aday: `interprocess`) uygulama başında doğrulanır.

**Consequences.**

- CLI hiçbir token veya port bilmez; erişim güvenliği dosya ve pipe izinlerine dayanır.
- IPC katmanı `thymbra-faces` içinde durur (ADR-016). Çekirdeği bilmez, yalnızca API çağrısı taşır.
- Test: iki çekirdek başlatma (ADR-007), bayat socket, sürüm uyuşmazlığı ve uzun workspace yolu zorunlu testlerdir.

**Açık kalan.** Daemon çalışmıyorken ne olacağı ve oturum açılışında daemon'u kimin başlatacağı ayrı kararlardır; `README.md` → *Açık kararlar* → A-6b.
