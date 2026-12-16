# ADR-012 — Agent step claiming

Status: Accepted (2026-12-13)

Karar: çekirdek agent başlatmaz (ADR-004). Bir `executor: agent` adımına sıra gelince adım `waiting` olur ve bağlı bir agent bu adımı MCP üzerinden üstlenir.

**Akış.**

1. Adım `waiting` olur ve bir `step_waiting` event'i üretir (`reason: needs_agent`).
2. MCP yüzüne bağlı bir agent bekleyen agent adımlarını listeler ve birini üstlenir (claim). Bir adımı aynı anda yalnızca bir agent üstlenebilir.
3. Agent planını sunar. Plan onayı ADR-004'e göre işler (`plan_approval: per_run | once`).
4. Onaydan sonra adım `running` olur. Agent ilerleme ve log gönderir, sonunda `outputs` ile sonucu bildirir.
5. Bağlı agent yoksa adım bekler ve kullanıcıya bildirim gider (ADR-010).

**Lease.** Üstlenme bir lease'dir: varsayılan süre 5 dakika, agent 1 dakikada bir `heartbeat` gönderir (`thymbra.toml` → `[agents]`, `docs/spec/workspace.md`). Heartbeat gelmeyen lease düşer ve log'a `claim_expired` yazılır; o agent'ın bu adım için yaptığı `call_tool` çağrıları artık reddedilir.

**Lease düşünce (2026-12-13, B-12).** Agent işi yarıda bırakmış olabilir, bu yüzden ADR-002'deki yarım adım kuralı uygulanır: adım `idempotent: true` ise yeniden `waiting` olur (`reason: needs_agent`) ve başka bir agent hemen üstlenebilir. `idempotent: false` ise adım `waiting` olur (`reason: interrupted`) ve insan karar verir: tekrar çalıştır (adım yeniden üstlenilebilir hâle gelir), tamamlandı say veya run'ı iptal et.

Testlerde akış değişirse bu ADR revize edilir.

**Uygulama notu (2026-12-16, adım 8a: agent akışı çekirdekte, MCP'siz).**

- Lease, `claim_step`'in döndüğü rastgele bir token'dır (32 bayt). Log'a yazılmaz ve yalnızca daemon'un belleğinde durur. Heartbeat'ler de log'a yazılmaz; `step_claimed`'deki `lease_until` ilk bitiş zamanıdır.
- Daemon yeniden başlayınca her claim düşer: agent lease'ini yeni daemon'a gösteremez. Adım için `claim_expired` yazılır ve yukarıdaki kural uygulanır.
- Bir insan planı değerlendirirken lease düşmez ve `agent_timeout` saymaz. Karar verilince lease yeniden başlar; timeout bekleme süresi kadar ileri kayar. `agent_timeout` claim'den sayılır; aşılırsa adım `reason: timeout` ile başarısız olur (idempotent ise yeni bir claim'le tekrar denenir).
- Agent'ın `idempotent` varsayılanı: onaylı planın bütün çağrıları salt okuyorsa `true` (ADR-018). Hiçbir yerleşik araç sayılmaz, çünkü `http.request` `POST` da gönderebilir. Çağrısız plan salt okur. Onaylı plan yoksa `false`'tur.
- `fail_step` (`reason: agent_failed`) tekrar denenmez: agent bilerek vazgeçti.
- Log `claim_expired`'dan hemen sonra biterse (arada çökme) adım `interrupted` sayılır; böylece idempotent olmayan bir adımı yanlışlıkla başka bir agent alamaz.

**Uygulama notu (2026-12-16, adım 8b: `thymbra mcp`).**

- `thymbra mcp` durum tutmaz. Her MCP aracı aynı adlı daemon metodudur, argümanları o metodun `params`'ıdır. Araç listesi agent'ın erişebildiği her şeydir; insan kararları için araç yoktur. Yeni IPC metotları: `get_procedure` (prosedür ve dosyası olduğu gibi) ve `report_progress`.
- Log'daki `agent` adı MCP istemcisinin `clientInfo` adıdır: `initialize`'dan, `initialize`'sız protokol sürümlerinde her isteğin kendisinden. İstemci ad vermezse `agent` yazılır. Agent kendine ad veremez; `claim_step`'in bunun için argümanı yoktur.
- Reddedilen bir çağrı (yanlış argüman, düşmüş lease, capabilities'e uymayan plan) araç hatasıdır: `isError: true` ve sebep metin olarak. Böylece agent sebebi okuyup yeniden deneyebilir. Bilinmeyen araç protokol hatasıdır.
- Daemon bağlantısı koparsa o çağrı hata döner ve sonraki çağrı yeniden bağlanır (gerekirse daemon'u başlatır). Kopan çağrı tekrar gönderilmez, çünkü daemon onu yapmış olabilir. Daemon durunca açık bağlantıları da kapanır.
- `report_progress` yalnızca canlıdır: local HTTP'nin `progress` olayı, mesaj maskeli; log'a bir şey yazılmaz.
- `call_tool` adım 8c'de gelir.

