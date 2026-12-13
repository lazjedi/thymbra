# ADR-007 — Single-writer rule

Status: Accepted

Önerilen karar: dosya türü başına tek yazar. Procedure dosyalarını yalnızca kullanıcı (editörü) yazar, run log'larını yalnızca çekirdek yazar. Üç yüz de çekirdek üzerinden yazar.

**Context.** Kullanıcı procedure dosyalarını Obsidian, VS Code gibi herhangi bir editörde düzenler. Motor çalışırken log yazar. Senkronizasyon aracı (Syncthing, Dropbox) dosyaları kopyalar. CLI, HTTP ve MCP aynı anda yazmak isteyebilir.

**Options.**

- Herkes her dosyaya yazar: çakışma ve kayıp güncelleme kaçınılmaz.
- Merkezi veritabanı: local-first ve “dosyalarım benim” ilkesine aykırı.
- Dosya türü başına tek yazar.

**Decision.**

- Procedure dosyaları: motor yalnızca okur, asla yeniden biçimlendirmez veya yazmaz.
- Tek istisna: yeni procedure dosyasını kullanıcı komutu (`thymbra new`) bir kez oluşturur ve `id:` alanını yazar. Sonrasında motor dosyaya yazmaz.
- Run log'lar: yalnızca çekirdek yazar. İnsan etkileşimi UI, CLI, HTTP veya MCP komutlarıyla olur. Log'u elle düzenlemek desteklenmez.
- Workspace başına tek çekirdek: OS dosya kilidi ikinci bir çekirdeğin aynı workspace'e yazmasını engeller. Daemon çalışmıyorsa yazan CLI komutları daemon'u kendisi başlatır, salt okuyan komutlar kilitsiz ve yazmadan okur (ADR-017).
- Çalışan run, başlangıçta aldığı procedure görüntüsünü kullanır (ADR-006). Düzenleme sonraki run'a yansır.
- Ayrıştırılamayan procedure `invalid` işaretlenir, schedule'ı duraklatılır ve bildirim üretilir. Eski geçerli sürüm sessizce çalıştırılmaz.
- Senkronizasyon çakışma kopyaları (örn. `.sync-conflict`) procedure olarak yüklenmez, ama raporlanır.

**Consequences.**

- Daemon ve CLI aynı kilit protokolünü paylaşmalıdır. Kilit testi (iki çekirdek başlatma) zorunlu bir testtir.
- Elle düzenlenmiş log, ayrıştırıcı tarafından `corrupt` olarak işaretlenir ve kullanıcıya raporlanır.

**Laz'ın kararı gereken nokta.** “Log'u elle düzenleme desteklenmez” kuralı kabul mü, yoksa kısıtlı bir elle düzeltme yolu mı gerekir?

-Kabul.

**Karar (2026-12-11).** Kabul: log elle düzenlenmez.
