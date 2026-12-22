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

**Uygulama notu (2026-12-16, adım 7).**

- Local HTTP daemon'un içinde, IPC'nin yanında çalışır (`thymbra-faces/src/http.rs`, hyper üzerinde axum). `127.0.0.1`'de, daemon başlarken işletim sisteminin seçtiği bir portu dinler: her workspace'in kendi daemon'u olduğu için sabit bir port çakışırdı. Adres `.thymbra/daemon.json` dosyasında (`http`) ve `thymbra daemon status` çıktısındadır. Başlayamazsa daemon nedenini log'a yazar ve HTTP olmadan çalışır.
- SSE akışı `GET /events` üç tür event taşır: log'a yazılan her event (`appended`), plugin ilerlemesi (`progress`) ve adım çıktısının her satırı (`output`).
  - Çıktı satırları, çıktı dosyasına yazılan maskeli metinden gelir. Böylece secret maskesi canlı akışa da uygulanır.
  - Satırlar ayrı bir kanaldan gider; çok yazan bir program run event'lerini ve bildirimleri geride bırakamaz.
  - Geride kalan istemci `lagged` alır ve durumu `GET /runs/{id}` ile yeniden kurar.
- Geç açılan pencere, adımın çıktı dosyasını `GET /runs/{run}/steps/{step}/output` ile okur.
- Tarayıcının `EventSource`'u token gönderemez; UI akışı `fetch` ile okur (adım 9).
- Plugin'lerin `progress` mesajları da artık maskelenir, çünkü server adımın secret'larını bilir.

**Uygulama notu (2026-12-17, adım 9a).** Arayüzün ayrıntılı tasarımı `docs/spec/ui.md` içinde. Görünümün referansı `spikes/ui-m3/` prototipi.
- Görünüm Material 3 Expressive. Framework kullanılmaz: vanilla JS, JSDoc ve `// @ts-check` ile tip denetimi, derleme adımı yok.
- Arayüz prosedür dosyalarına hiç yazmaz. Yaptığı iki yazma işi uygulamayla paketlenen CLI'dan geçer:
  - "Create workspace here", `thymbra init`'i çalıştırır.
  - "New procedure", `thymbra new`'i çalıştırır. `new` dosyayı bir kez oluşturur (ADR-007'nin istisnası). Dosya sonra kullanıcının varsayılan Markdown editöründe açılır.
- Uygulama açıldığında daemon çalışmıyorsa onu kendisi başlatır (ADR-017).
- Tepsi: pencere kapatılınca uygulama tepside kalır. Linux'ta bu varsayılan olarak kapalıdır, çünkü GNOME eklentisiz tepsi simgesi göstermez.
- OS bildirimlerini yalnızca daemon gönderir, uygulama göndermez.

**Uygulama notu (2026-12-18, adım 9e).** Tepsi simgesi çalışan run sayısını göstermez; durumu renkli bir noktayla gösterir (`docs/spec/ui.md`, *Tray*):
- kırmızı: pencere son öne geldiğinden beri başarısız olan bir run var (pencere öne gelince söner; iptal kırmızı yakmaz);
- sarı: bir şey seni bekliyor;
- yeşil: çalışan bir run var.

Sayılar simgenin ipucunda yazar. "Keep running in the tray" ayarı üst çubuktaki ayarlar menüsündedir. İlk kapanışta bir diyalog bunu bir kez söyler. "New procedure" girilen adı başlık olarak yazar (`thymbra new <id> --title <ad>`).

**Uygulama notu (2026-12-19, Plugins sayfası).** Ayarlar menüsündeki "Plugins…" ana alanda bir sayfa açar (`docs/spec/ui.md`, *Plugins*). Veriyi daemon'ın `GET /plugins` okumasından alır. Kurma, güvenme, güveni geri alma ve silme işleri yine paketlenen CLI'dan geçer: `thymbra plugin add | trust | untrust | rm`. Arayüzün yazma işleri bu yüzden ikiden fazla olur, ama hepsi CLI'nın komutlarıdır ve arayüz hiçbir dosyaya kendisi yazmaz. Bir plugin'in güvenini bekleyen adımda "Review plugin" düğmesi o plugin'in kartını açar.

**Uygulama notu (2026-12-20, Secrets sayfası).** Ayarlar menüsündeki "Secrets…" ana alanda bir sayfa açar (`docs/spec/ui.md`, *Secrets*). Sayfa ayarlı secret'ları ve bu workspace'in kullanıp değeri olmayan adları gösterir; veriyi daemon'ın `GET /secrets` okumasından alır. Değer ayarlamak ve silmek yine paketlenen CLI'dan geçer: `thymbra secret set | rm`. Değer CLI'ya argüman olarak değil standart girdiden verilir. Ayarlı olmayan bir secret'ın adı geçtiği üç yerde "Set…" düğmesi vardır: plugin kartı, procedure onay kartı ve `missing_value` ile başarısız olan adım.

**Uygulama notu (2026-12-20, Notifications sayfası).** Ayarlar menüsündeki "Notifications…" ana alanda bir sayfa açar (`docs/spec/ui.md`, *Notifications*). OS bildirimlerinin ana anahtarı ve dört run değişikliği için birer anahtar kullanıcının `settings.toml` dosyasını değiştirir; bu iş yine paketlenen CLI'dan geçer: yeni `thymbra notifications on | off | events <list>`. Komut yalnızca bu anahtarları değiştirir, dosyanın geri kalanını ve yorumları korur. Workspace'in webhook'u salt okunur gösterilir, URL'si hiç gösterilmez; düzenlemek için "Open thymbra.toml" dosyayı kullanıcının editöründe açar (ADR-007). Deneme mesajlarını daemon gönderir (`POST /notifications/test`), çünkü bütün bildirimleri o gösterir.

**Uygulama notu (2026-12-20, Daemon sayfası).** Ayarlar menüsündeki "Daemon…" ve üst çubuktaki daemon çipi ana alanda bir sayfa açar (`docs/spec/ui.md`, *Daemon page*). Sayfa açık workspace'in daemon'unun durumunu yeni `thymbra daemon status --json` ile okur, böylece uygulama bağlı değilken de çalışır. "Start the daemon at login" anahtarı `thymbra daemon install | uninstall` çalıştırır; yalnız daemon girişte başlar, uygulamanın kendisi başlamaz. Zamanlanmış prosedür varken kapatmadan önce sorar. "Restart daemon" önce sorar, açık run'lar varsa çalışan adımların kesileceğini söyler (ADR-002, ADR-012), sonra `thymbra daemon stop` çalıştırır ve bağlantı döngüsü daemon'u yeniden başlatır. Sürüm uyuşmazlığı çubuğunda da aynı düğme vardır. Yazmalar yine paketlenen CLI'dan geçer.

**Uygulama notu (2026-12-20, Runs sayfası).** Run geçmişi ana alanda bir sayfadır (`docs/spec/ui.md`, *Runs*). Kenar çubuğundaki "All runs" ve prosedür sayfasındaki "Show all N runs" (o prosedüre süzülmüş) açar. Prosedür, durum (çoklu seçim) ve zaman (bugün, 7 gün, 30 gün, hepsi; başlangıç 7 gün) süzgeçleri vardır; satırlar güne göre gruplanır, ilk 50'den sonra "Show 50 more" gelir. Sayfa uygulamanın `GET /runs` ile zaten okuduğu listeyi süzer, API değişmez; daemon'dan sayfa sayfa okumak SQLite dizinini bekler (ADR-006). Sayfadan açılan bir run'da "← Runs" süzgeçleri, gösterilen satırları ve kaydırma yerini geri getirir.

**Uygulama notu (2026-12-21, run'ları sayfa sayfa okumak).** Run dizini (ADR-006) geldi; uygulama artık bütün run'ları bir kerede okumuyor. Kenar çubuğu ve tepsi en yeni 50 run'ı ve bitmemiş bütün run'ları okur. Prosedür sayfası kendi prosedürünün en yeni 20 run'ını okur. Runs sayfası süzgeçlerini `GET /runs` sorgusuna çevirir ve sayfaları `before` ile okur; satırları ve sayıyı (`total`) daemon verir. Olaylarından sonra yeniden okunan bir run listede yerinde güncellenir. Süzgeçlere giren ya da onlardan çıkan bir run sayfanın gösterdiği satırların yeniden okunmasına yol açar. Sayfanın altında, soluk, run'ların ne kadar saklandığı yazar (`GET /status`'taki `retention_days`).

**Uygulama notu (2026-12-22, açık tema, dar pencere, About ve Feedback).** Açık tema ve dar pencere (en küçüğü 400 × 500) ekran ekran gözden geçirildi (`docs/spec/ui.md`, *Look* ve *Window*): soluk yazılar da en az 4,5:1 kontrasttadır, sayfalar yana kaymaz, kaydırma çubukları incedir ve yalnızca fare üzerlerindeyken görünür. Ayarlar menüsündeki "About…" sürümleri ve bağlantıları gösteren bir sayfa açar (`docs/spec/ui.md`, *About*); "Feedback" GitHub'daki issues sayfasını tarayıcıda açar. Uygulamanın tarayıcıda açtığı adresler Rust tarafında sabittir; JavaScript yalnızca birinin adını verir.
