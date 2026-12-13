# ADR-001 — Scheduling semantics

Status: Accepted

Önerilen karar: kaçırılan çalıştırma varsayılan olarak tek bir late run ile telafi edilir, örtüşen çalıştırma atlanır ve zamanlar IANA saat dilimiyle saklanır.

**Context.** Desktop motoru bilgisayar uykudayken veya kapalıyken tick üretemez. Kaçırılan occurrence'ın ne olacağı, iki çalıştırmanın örtüşmesi ve DST geçişleri çekirdeğin en kolay yanlış yazılan kısmıdır.

**Options.**

- Missed run: A) hepsini atla (cron gibi), B) hepsini telafi et, C) tek bir late run ile telafi et.
- Overlap: `skip`, `queue(1)` veya `allow`.
- Schedule grammar: 5 alanlı cron, rrule veya ikisi birden.

**Decision.**

- Procedure başına `missed: skip | once | all` alanı, varsayılan `once`. Telafi edilen run log'da `late` etiketi taşır.
- Procedure başına `overlap: skip | queue | allow`, varsayılan `skip`. Atlanan occurrence log'a nedeniyle yazılır, sessizce kaybolmaz.
- Schedule, yerel duvar saati + IANA tz id olarak dosyada açıkça yazılır. Run log UTC anını, tz id'yi ve yerel saati saklar.
- DST: var olmayan yerel saat (ileri geçiş) boşluktan sonraki ilk geçerli ana kayar. Çift geçen saat (geri geçiş) bir kez çalışır.
- v1 grammar yalnızca cron ve `every <süre>` kısayoludur. rrule v1 dışıdır.
- `schedule` yazılmış bir procedure'da `tz` zorunludur; yoksa doğrulama hatası verir (2026-12-13). Sistem saat dilimine sessizce düşmek, bilgisayarın saat dilimi değişince rutinin kaymasına yol açar.
- `every <süre>` duvar saatine değil, mutlak süreye bağlıdır ve Unix epoch'una (UTC) hizalanır: occurrence'lar `k × süre` anlarıdır (ör. `every 6h` → 00:00, 06:00, 12:00, 18:00 UTC). DST'den etkilenmez, geç çalışan bir run sonraki anı kaydırmaz ve hiçbir durum saklamak gerekmez; çekirdek yeniden başlasa da aynı anları hesaplar. Kaçırılan anlar `missed` kuralına göre son run log'unun `scheduled_for` değerinden bulunur. Yerel saate bağlı bir zaman isteyen kullanıcı cron kullanır.

**Decision — atlanan occurrence'ların kaydı (2026-12-13, C-1).** Her atlanan occurrence için ayrı bir run dosyası açılmaz; aksi hâlde `every 1m` bir rutin bir gün boyunca insan adımında beklediğinde 1440 dosya oluşurdu.

- `overlap` ile atlanan occurrence (`skip`, ya da `queue` doluyken), onu engelleyen run'ın log'una bir `occurrence_skipped` event'i olarak eklenir: `scheduled_for`, `reason: overlap`. UI bunu o run'ın üstünde gösterir ve bir bildirim gider (ADR-003).
- `missed: skip` ile atlanan occurrence'lar her uyanışta tek bir run dosyasında toplanır: tek event'i `run_skipped`, alanları `reason: missed`, `count`, `first`, `last`.
- `missed: once` ile çalışan late run, telafi etmediği önceki occurrence'ları kendi log'unda tek bir `occurrence_skipped` event'iyle kaydeder: `reason: missed`, `count`, `first`, `last`.
- Scheduler "bu an zaten değerlendirildi" bilgisini run'ların `scheduled_for` değerlerinden ve bu kayıtlardan okur; aynı aralık iki kez işlenmez.

**Consequences.**

- Scheduler durumu run log'lardan türetilir. rusqlite yalnızca yeniden üretilebilir index olarak kalır.
- Çekirdek ayrı bir daemon olarak çalışmalıdır. Tauri penceresi kapanınca scheduler durmaz.
- Zaman kaynağı soyutlanır (fake clock). Uyku/uyanma, saat değişimi ve DST için test matrisi zorunludur.

**Laz'ın kararı gereken nokta.** Varsayılan `missed: once` ve "çekirdek UI'dan bağımsız daemon" kabul mü?
