# ADR-003 — Human step ve automated step

Status: Accepted

Önerilen karar: tek procedure dosyası, adım başına `executor` alanı. Varsayılan `human`; diğerleri `agent` ve `plugin:<id>`.

**Context.** Thymbra'nın ayırt edici iddiası, aynı prosedürün insan ve agent tarafından çalıştırılabilmesi ve her çalıştırmanın log bırakmasıdır. Bunun çalışması için insan bekleyen adımın motor tarafında birinci sınıf bir durum olması gerekir.

**Options.**

- İnsan ve otomatik prosedürler için ayrı dosyalar: basit, ama karışık iş akışları ikiye bölünür.
- Prosedür başına tek executor: hibrit iş akışını anlatamaz.
- Adım başına executor, tek dosya.

**Decision.**

- Adım başına `executor`. Shell komutu da dahil tüm otomasyon, yerleşik bir plugin (`plugin:shell`) olarak ifade edilir. Böylece v1'de üç executor türü kalır.
- `human` adımı run'ı `waiting` durumuna geçirir ve bir `step_waiting` event'i üretir (`reason: needs_input`, `docs/spec/run-log.md`). Event OS bildirimi ve üç yüzde (CLI, HTTP, MCP) görünür.
- İnsan adımı varsayılan olarak zaman aşımına uğramaz, çünkü günler sürebilir. İsteğe bağlı `remind_after` ve `timeout` alanları vardır.
- Adımı tamamlamak bir komuttur (UI, `complete` CLI komutu veya HTTP). MCP üzerinden tamamlanamaz: insan adımını bir agent'ın kapatması, insan kararını atlatır (`docs/spec/interfaces.md`). Kullanıcı run log'u elle düzenlemez (ADR-007).
- Onay, executor'dan bağımsız ayrı bir alandır: `approval: none | before | after`. `before` adım başlamadan insan onayı ister, `after` adım bittikten sonra sonucun gözden geçirilmesini ister. Hangi adımda onay gerektiği procedure içinde adım adım seçilir.
- Ret (2026-12-13): `before` reddi adımı çalıştırmadan `skipped` yapar (`reason: rejected`); sonraki adımlar normal devam eder ve `when:` ile bu durumu okuyabilir. `after` reddi adımı `failed` yapar (`reason: rejected`), çünkü adımın yan etkisi gerçekleşmiştir; ardından `on_failure` kuralı uygulanır.

**Consequences.**

- Aynı prosedürde “insan onaylar, agent çalıştırır” deseni doğrudan yazılabilir.
- Uzun süre `waiting` kalan run, ADR-001'deki `overlap: skip` ile birleşince sonraki occurrence'lar atlanır ve bekleyen run'ın log'una `occurrence_skipped` olarak yazılır. Bildirim bu durumu görünür kılmalıdır.

**Laz'ın kararı gereken nokta.** v1 executor listesi `human`, `agent`, `plugin:<id>` olarak yeterli mi, yoksa `shell` ayrı bir executor mu olsun?

-Bir yukarıda dediğim kurallar geçerli olsun. Hatta rutinin hangi adımında insanın onay vermesi gerektiği seçilebilsin.

**Karar (2026-12-10).** Kabul. v1 executor listesi `human`, `agent`, `plugin:<id>`; shell yerleşik `plugin:shell` olarak kalır. Onay noktaları `approval` alanıyla adım bazında seçilir.
