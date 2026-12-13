# ADR-006 — Run log schema ve versioning

Status: Accepted

Önerilen karar: run başına bir Markdown dosyası. Frontmatter yalnızca değişmeyen alanları taşır, gövde append-only event bloklarından oluşur ve durum bu event'lerden türetilir.

**Context.** Run log hem insan tarafından okunacak hem de motor tarafından yeniden çözülecek. Dosya formatları zamanla değişir ve kullanıcının eski log'ları asla sessizce bozulmamalıdır.

**Options.**

- Değişken frontmatter + gövde: kolay okunur, ama çökme anında tutarsız yarım yazım riski vardır.
- Tamamıyla append-only event log: çökmeye dayanıklı, durum türetilir.
- Yan dosya (`.jsonl`) + üretilen Markdown: iki kaynak doğruluğu, senkronizasyon sorunu çıkarır.

**Decision.**

- Frontmatter (oluşturma anında yazılır, sonra değişmez): `schema`, `run_id`, `procedure_id`, `procedure_hash`, `scheduled_for` (UTC), `tz`. Alanların tam listesi `docs/spec/run-log.md` içindedir.
- Procedure kimliği dosya adından değil, procedure frontmatter'ındaki `id:` alanından gelir. Dosya yeniden adlandırılsa da run geçmişi bağlı kalır.
- Gövde: kendi içinde tamamlanan, sınırlayıcıyla biten event blokları. Yarım kalan son blok okurken yok sayılır.
- Run durumu event'lerin yeniden oynatılmasıyla bulunur. rusqlite yalnızca önbellek olarak kalır ve silinse yeniden üretilir.
- Çalıştırılan adımlar log'a yazılır. Böylece prosedür sonradan düzenlense bile log neyin çalıştığını gösterir.
- Her dosyada `schema: <int>` vardır. Motor N ve N-1'i okur, N yazar. Geçiş yalnızca açık bir `migrate` komutuyla, önce yedek alınarak yapılır.
- Daha yeni bir schema gören motor dosyayı salt-okunur açar ve açıklayıcı hata verir.

**Consequences.**

- Log büyür. Saklama süresi ADR-014'te belirlendi (varsayılan 365 gün).
- Schema değişikliği bir migration testi ve eski örnek log seti gerektirir.

**Laz'ın kararı gereken nokta.** Log'lar prosedürün yanında mı yoksa merkezi bir `runs/` klasöründe mi dursun?

-Merkezi klasörde dursun.

**Karar (2026-12-11).** Log'lar workspace kökündeki merkezi `runs/` klasöründe durur.
