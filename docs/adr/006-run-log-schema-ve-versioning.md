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

**Uygulama notu (2026-12-21, run dizini).** Önbellek `.thymbra/index.sqlite` dosyasıdır (`rusqlite`, SQLite gömülü derlenir, WAL kipinde). Her run log'u için bir satır tutar: `GET /runs`'ın verdiği alanlar, run'ın bitip bitmediği ve ne zaman bittiği, dosyanın boyutu ve değişme zamanı. Okunamayan log'lar da nedenleriyle birlikte ayrı bir tabloda durur. Dizini yalnız daemon yazar. Daemon başlarken yalnızca boyutu ya da değişme zamanı değişen log'ları okur ve bunu birkaç iş parçacığıyla yapar; sonra yazdığı her event'ten sonra o log'un satırını günceller. Daemon olmadan CLI dosyanın bir kopyasını belleğe alır, kopyayı aynı yolla günceller ve hiçbir şey yazmaz. Başka sürümden kalan (`PRAGMA user_version`) ya da açılamayan bir dizin silinir ve log'lardan yeniden kurulur; `thymbra daemon reindex` aynı şeyi elle yapar. Log'lar doğruluğun kaynağı olarak kalır: dizin silinse hiçbir şey kaybolmaz. Run listeleri artık sayfalıdır (`GET /runs`, MCP `list_runs`, `thymbra runs`; varsayılan en yeni 50). 5.000 run'lık bir workspace'te `thymbra runs` 5 saniyeden 240 ms'ye indi. İlk kurulum her log'u okur; bu yüzden daemon'ı başlatan bir komut, başlattığı daemon kilidi tutarak çalıştığı sürece 10 saniyeden fazla, en çok 5 dakika daha bekler.
