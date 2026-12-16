# ADR-005 — Plugin boundary

Status: Accepted (2026-12-12)

Karar: plugin = MCP server + ince bir Thymbra manifest'i. Ayrı bir plugin protokolü yazılmaz. Her adım kendi server sürecinde çalışır ve timeout'ta süreç grubu öldürülür.

**Context.** “Herkes kendine göre şekillendirir” vaadi, plugin yazmak için Rust bilmeyi gerektirmemelidir. Bir plugin çöktüğünde veya takıldığında motor ve scheduler etkilenmemelidir.

**Options.**

- A) Süreç içi Rust trait: hızlı, ama plugin çökmesi motoru düşürür ve yalnızca Rust ile yazılır.
- B) Ayrı süreç, stdio üzerinde JSON: dil bağımsız, yalıtılmış, zaman aşımında öldürülebilir.
- C) WASM bileşeni: güçlü sandbox, ama araç zinciri ağır ve I/O desteği ek iş gerektirir.
- D) Plugin = MCP server: mevcut ekosistemi kullanır, ama adım yaşam döngüsü (timeout, iptal, idempotency bildirimi) MCP'nin kapsamında değildir.

**Decision.** D seçeneğinin bir türevi (spike'taki olası sonuçlardan A); kararın gerekçesi ve ölçümler aşağıdaki *Tarihçe* bölümündedir.

- Plugin, stdio üzerinden konuşan bir MCP server'dır. Yanında ince bir manifest (`thymbra-plugin.toml`) durur: `id`, `version`, `command`, `env`, `secrets` ve `secret_env`, `capabilities` → başlatma argümanı eşlemesi (`docs/spec/workspace.md`).
- Adımın bir tool çağrısıdır: `tool` + `with` argümanları. `structuredContent` adımın `outputs`'u olur (ADR-011).
- Her adım kendi server sürecinde çalışır. stderr run log'a gider.
- Her adımın bir `timeout` değeri vardır (workspace varsayılanı, adımda geçersiz kılınır). Aşımda süreç grubu öldürülür; MCP iptaline güvenilmez.
- Hata eşleme: `isError` sonucu ve JSON-RPC hatası → `failed`, `reason: tool_error`. Süreç çökmesi veya EOF → `failed`, `reason: plugin_crashed`.
- `idempotent` varsayılanı tool annotation'larından türetilir (`readOnlyHint` → `true`, aksi `false`); bunlar güvenilmeyen ipuçlarıdır ve procedure geçersiz kılabilir (ADR-002).
- MCP `progress` bildirimi `progress` event'ine eşlenir: oran (0–1) ve kısa mesaj. Çekirdek bunu UI'ya saniyede en fazla birkaç kez iletir; bildirmeyen adım belirsiz ilerleme olarak gösterilir (ADR-010).
- Yerleşik plugin'ler (`shell`, `http`, `notify`, `git`) çekirdek içindedir ve aynı adım modelini (girdi, `outputs`, hata nedeni, timeout, progress) kullanır. Sık kullanılan servis entegrasyonları ayrı bir mekanizma değil, aynı sözleşmeyi kullanan first-party plugin'lerdir; GitHub ve takvim sonraki aşamadadır.
- Tek dosyalık basit betikler için plugin yazmak gerekmez: `plugin:shell` kullanılır.
- İstemci: `rmcp` (resmî Rust SDK). Server süreçleri `process-wrap` ile başlatılır: Unix'te kendi process group'unda, Windows'ta bir Job Object içinde. Timeout'ta çekirdek süreç ağacını kendisi öldürür; rmcp'nin istemci bırakıldığında yaptığı temizlik (~3 sn gecikmeli) beklenmez (aşağıda *rmcp doğrulaması*).

**Consequences.**

- Her adım bir süreç başlatma maliyeti taşır (spike: 162–269 ms). Sık çağrılan işler için uzun ömürlü server modu sonraki aşamaya bırakılır.
- Plugin yazarı MCP ekosisteminin SDK'larını ve hazır server'larını kullanabilir; Rust bilmesi gerekmez.
- Plugin'ler v1'de işletim sistemi düzeyinde kısıtlanmaz. `capabilities` yolları yalnızca server destekliyorsa başlatma argümanına çevrilerek uygulanır (ADR-014'teki güvenlik uyarısı bu yüzden vardır). `plugin:shell` için `read`/`write` hiç uygulanamaz; bu onay ekranında açıkça yazılır (ADR-004).
- Agent adımları plugin'leri `call_tool` ile çağırır; bu durumda server adım boyunca açık kalır ve onaylı planın yollarına daraltılarak başlatılır (ADR-018).

**rmcp doğrulaması (2026-12-13).** İlk spike'taki kontroller `rmcp` 3.13 ile tekrarlandı (`spikes/rmcp/`), üç işletim sisteminde (GitHub Actions) çalıştırıldı ve hepsi geçti: başlatma + initialize 100–361 ms, annotation'lar, `structuredContent`, `isError` eşlemesi, progress bildirimleri, kendi timeout'umuz, çökmede bekleyen çağrının kapanması, server-filesystem'in başlatma argümanıyla yol kısıtı. Tek önemli fark: rmcp, istemci bırakılınca server'ı arka planda ve yaklaşık 3 saniye sonra öldürüyor; çekirdeğin kendi süreç grubu öldürmesi 3–5 ms sürdü ve alt süreçleri de kapattı. Windows'ta alt süreçlerin öldürülmesi ayrıca denenmedi; ilk plugin runner testlerinde yapılır.

**Uygulama notu (2026-12-14, adım 5a).**

- Server'ı `process-wrap` ile çekirdek kendisi başlatır (Unix'te süreç grubu, Windows'ta Job Object). `rmcp`'ye yalnızca stdin ve stdout'u verir (`transport-async-rw`); rmcp'nin kendi süreç başlatıcısı kullanılmaz. Böylece süreç ağacını öldürmek hep çekirdeğin elindedir ve `unsafe` gerekmez.
- Windows'ta alt süreçlerin öldürülmesi artık test ediliyor (`crates/thymbra-core/tests/plugins.rs`): timeout ve iptalde torun süreç de kapanıyor.
- El sıkışma: `rmcp` 3.14 yeni MCP sürümünü (2026-07-28, `server/discover`) de konuşuyor. Önce o denenir; bilmeyen server'a eski `initialize` gönderilir. Testler eski tarz, elle yazılmış bir server kullanır (`test-helper`, `mcp` komutu).
- Çağrı bitince server kibarca kapanmayı beklemeden süreç ağacıyla birlikte öldürülür; adım başına bir süreç olduğu için kaybedilecek bir durum yoktur.
- `readOnlyHint` adım çalışırken `tools/list`'ten okunur ve yalnızca bellekte tutulur. Çekirdek yeniden başlarsa bilinmez; `idempotent` yazılmamış yarım kalmış bir adım bu yüzden insanı bekler. Bu, ADR-002'nin güvenli yönüdür.
- `structuredContent` yoksa sonucun metni `outputs.text` olur (en çok 16 KiB). Böylece yalnızca metin döndüren server'ların çıktısı da `when:` koşullarında kullanılabilir.

**Uygulama notu (2026-12-15, adım 6b).**

- Yerleşik `plugin:http` ve `plugin:notify` çekirdekte çalışır; `plugin:git` adım 6c'de eklendi (ADR-009, uygulama notu). HTTP istemcisi `reqwest` 0.13'tür: TLS rustls ile yapılır, sertifikalar işletim sisteminin deposuna göre doğrulanır, işletim sisteminin proxy ayarları geçerlidir.
- `plugin:http` capability'leri gerçekten uygular (ADR-004): URL'nin ana makinesi `hosts` içinde olmalıdır. Yönlendirmeler de en çok 10 kez, yalnızca `hosts` içindeki makinelere ve https'ten http'ye inmeden izlenir. `${{ … }}` içermeyen bir URL'yi doğrulayıcı da denetler.
- 2xx dışındaki bir durum kodu adımı `reason: tool_error` ile başarısız yapar; yanıtın tamamı adımın çıktı dosyasındadır (`curl --fail` gibi). Çıktılar: `status`, `headers`, kısa bir UTF-8 gövdede `body`, JSON yanıtta `json`. `set-cookie` değerleri ne çıktıya ne çıktı dosyasına yazılır.
- Yerleşik plugin'lerde `tool` alanı yoktur. Süreç başlatmayan `http` ve `notify` adımlarında `env` de yoktur.
- Biçim ve kurallar `docs/spec/procedure-format.md` içinde, *HTTP steps* ve *Notify steps* başlıklarında.

## Tarihçe

İlk öneri (2026-12-10) B seçeneğiydi: kendi stdio JSON protokolümüz ve `protocol`, `idempotent` alanları olan bir manifest. Sözleşme dondurulmadan önce MCP spike'ı yapılmasına karar verildi. Aşağıdaki notlar o sürecin kaydıdır.

**Laz'ın kararı gereken nokta.** MCP spike'ı (yarım gün) yapılsın mı, yoksa B doğrudan dondurulsun mu?

-Seçimini onaylıyorum dondurulmasın? Birde Plugin desteğinin yanı sıra plugin gerektirmeden sık kullanılan servislerle entegrasyonu düşünebiliriz.

**Karar (2026-12-10).** B kabul, ama sözleşme henüz dondurulmaz: önce yarım günlük MCP spike'ı yapılır, sonuca göre dondurulur.

MCP spike'ı yapılsın. Ama bana önce onun ne olduğunu açıklaman lazım.

**Spike planı (yarım gün, atılık kod).** Soru: plugin'ler kendi protokolümüz yerine MCP server olabilir mi?

1. Rust MCP istemcisiyle 1–2 hazır MCP server'a bağlan, bir tool çağrısını Thymbra adımı olarak çalıştır.
2. Ölç: timeout ve süreci öldürme, iptal, `progress` bildirimi, hata eşleme, süreç başlatma maliyeti.
3. Tool annotation'larının (read-only, destructive, idempotent ipuçları) ADR-002'deki `idempotent` varsayılanına eşlenip eşlenemeyeceğine bak. Bunlar güvenilmeyen ipuçlarıdır; procedure geçersiz kılabilmelidir.

Olası sonuçlar: A) plugin = MCP server, kendi protokolümüz kalkar; B) kendi küçük protokolümüz kalır, üstüne her MCP server'ı adım olarak çalıştıran bir `plugin:mcp` köprüsü eklenir; C) yalnızca kendi protokolümüz.

**Spike sonuçları (2026-12-12).** El yazımı bir Rust JSON-RPC istemcisi, resmi örnek MCP server'larına (everything ve filesystem, protokol 2025-06-18) stdio üzerinden bağlandı. rmcp SDK'si test edilmedi, ölçülen protokolün kendisiydi.

| Test | Sonuç | Thymbra için anlamı |
| --- | --- | --- |
| Başlatma maliyeti | Başlatma + initialize 162–269 ms (5 deneme) | Adım başına yeni süreç kabul edilebilir |
| Annotation'lar | 13/13 ve 14/14 araçta var | ADR-002 `idempotent` varsayılanı doğrudan türetilebilir |
| Başarılı sonuç | Metin ve `structuredContent` dönüyor | `structuredContent` adım `outputs`'u olur, `when:` koşulları kullanır (ADR-011) |
| Hata | Hatalı argüman ve bilinmeyen araç `isError` sonucu olarak geldi | `failed`, `reason: tool_error`; JSON-RPC hatası da ayrıca eşlenmeli |
| İlerleme | 4 bildirim, 0.25 → 1.00 | Doğrudan `progress` event'ine eşlenir (ADR-010) |
| İptal | Server iptali yok saydı; 8 bildirim gelmeye devam etti, süreç yaşıyordu | MCP iptaline güvenilemez; timeout'ta süreç grubu öldürülür |
| Süreç öldürme | 5 ms, temiz | Timeout uygulaması güvenilir |
| Çökme | EOF'ta bekleyen çağrı kapandı | `failed`, `reason: plugin_crashed` |
| Yol kısıtı | filesystem server izinli klasör dışını reddetti | Procedure `capabilities` yolları server başlatma argümanlarına çevrilebilir; bu protokol değil, server'a özgü bir kural |

**Değerlendirme.** MCP; istek, sonuç, yapılandırılmış çıktı, hata, ilerleme ve idempotency ipuçlarını zaten karşılıyor. Eksikleri protokol düzeyinde değil: kesin iptal (süreci öldürerek biz sağlıyoruz) ve başlatma bilgisi, secret bildirimi, sürüm gibi kurulum verisi. Bu yüzden ikinci bir protokolü sürdürmek gereksiz bakım olur.

**Spike sonrası öneri.** A'nın bir türevi: plugin = MCP server + ince bir Thymbra manifest'i (`command`, `env`, `secrets`, `capabilities` → başlatma argümanı eşlemesi, sürüm). Her adım kendi server sürecinde çalışır; timeout'ta süreç grubu öldürülür. Yerleşik plugin'ler (`shell`, `http`, `notify`, `git`) çekirdek içindedir ve aynı adım modelini kullanır. Yazım kolaylığı için tek dosyalık basit betikler `plugin:shell` ile çalışır. rmcp istemcisi uygulama başında ayrıca doğrulanır.

**Karar (2026-12-12).** Kabul: plugin = MCP server + ince Thymbra manifest'i. Ayrı bir plugin protokolü yazılmaz; sözleşme MCP üzerine dondurulur.
