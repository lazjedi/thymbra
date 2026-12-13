# ADR-010 — v1 UI kapsamı ve canlı run izleme

Status: Accepted

Önerilen karar: v1 UI prosedür düzenlemez, salt okunurdur. Odak noktası run'ların gerçek event'lerden beslenen canlı izlenmesidir.

**Context.** Görsel ve metin editörü, format korumalı geri yazma gerektirir ve UI'nın en pahalı parçasıdır. Markdown zaten her editörde yazılabilir. Run'ın ilerlemesini canlı izleyebilmek ise v1 için zorunludur.

**Decision — kapsam.**

- Prosedür listesi, “editörde aç” düğmesi, ayrıştırma ve doğrulama hataları.
- Run izleme, onay ve tamamlama düğmeleri, run geçmişi.
- Metin ve görsel editör sonraki sürüme bırakılır. Bu sayede prosedür dosyalarına yalnızca kullanıcının editörü yazar ve ADR-007 esnetilmez.

**Decision — veri akışı.**

- Çekirdek event'leri local HTTP üzerinden SSE ile yayınlar: run başladı, adım başladı, `progress`, insan bekliyor, adım bitti, hata, yeni attempt, adım atlandı.
- Bağlantı koparsa veya pencere sonradan açılırsa UI durumu run log'undan yeniden kurar (ADR-006). Geç açılan pencere geçmiş animasyonları oynatmaz, güncel durumu gösterir.
- Ekrandaki durum hiçbir zaman log'la çelişmez. Sahte veya zamana dayalı ilerleme çubuğu yoktur.

**Decision — görünüm.** CI pipeline'ına benzer dikey adım listesi.

| Durum | Görünüm |
| --- | --- |
| pending | Soluk |
| running | İlerleme biliniyorsa dolan çubuk, bilinmiyorsa belirsiz ince animasyon; geçen süre ve son log satırı |
| waiting | En dikkat çekici durum: sarı, hafif nabız; onay veya tamamlama düğmeleri adımın üstünde |
| succeeded | Kısa onay işareti geçişi, sonra sabit |
| failed | Kırmızı ve sabit; titreme veya döngü yok; hata mesajı açılır |
| skipped | Soluk, üstü çizili değil; “koşul sağlanmadı” gibi neden etiketi (ADR-011) |

- Adımları birleştiren çizgi tamamlandıkça dolar.
- Genel ilerleme, run'ın izlediği yoldaki tamamlanan adım sayısına göre hesaplanır. Atlanan dallar paydadan düşer.
- Agent adımlarında onaylanan plan ve ajanın Thymbra üzerinden yaptığı her araç çağrısı (`tool_called` event'leri, ADR-018) alt satırlar olarak akar. Agent'ın kendi araçları burada görünmez.
- Pencere kapalıyken tepsi simgesi çalışan run sayısını gösterir. `waiting` veya `failed` durumunda OS bildirimi gelir.
- Animasyonlar CSS transition ile yapılır. “Hareketi azalt” ayarı açıksa yalnızca renk ve ikon değişir.

**Consequences.**

- HTTP yüzüne bir SSE uç noktası eklenir; token ve Origin kuralları (ADR-004) burada da geçerlidir.
- Plugin protokolüne `progress` event'i eklenir (ADR-005).

**Laz'ın kararı gereken nokta.** Her adımın canlı log çıktısı (stdout/stderr) varsayılan olarak açık mı görünsün, yoksa tıklayınca mı açılsın?

**Karar (2026-12-11).** Canlı log çıktısı varsayılan olarak açık: her adımın altında stdout ve stderr canlı akar, kullanıcı isterse daraltır. Uzun çıktıda ekranda son satırlar tutulur, tamamı run log'undadır. Secret maskesi (ADR-008) canlı akışa da uygulanır.
