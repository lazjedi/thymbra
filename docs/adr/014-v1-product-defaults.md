# ADR-014 — v1 product defaults

Status: Accepted (2026-12-13)

**Komut adı.** CLI ve daemon'un adı `thymbra`. Ürün adıyla aynı olması gelecekteki karışıklığı önler.

**Platformlar.** v1 macOS, Windows ve Linux'u destekler.

**Bildirimler.**

- Varsayılan kanal işletim sistemi bildirimidir ve ayarlardan kapatılabilir.
- İsteğe bağlı webhook kanalı yerleşik `notify` / `http` üzerinden sunulur.
- Ek kanallar plugin olarak eklenebilir.
- E-posta, SMTP sunucusu gibi harici bir kaynak gerektirdiği için ilk sürümlerde yoktur.
- Uygulama notu (2026-12-14, adım 4d): OS bildirimlerini daemon `notify-rust` crate'iyle gösterir (Linux'ta D-Bus, macOS'ta bildirim merkezi, Windows'ta toast). Kayıtlı bir uygulama kimliği olmadığından bildirim Windows'ta PowerShell'den, macOS'ta sistemin varsayılan uygulamasından geliyor gibi görünür; 9. adımdaki Tauri uygulaması bunu düzeltebilir. Hangi olayın bildirim ürettiği `docs/spec/interfaces.md` içinde.
- Uygulama notu (2026-12-15, adım 6b): Webhook kanalı `thymbra.toml` içindeki `[notify.webhook]` ile kurulur. Slack, Discord ve Google Chat'te URL'nin kendisi gizli olduğundan ve `thymbra.toml` git'e gidebileceğinden, URL ya `url` ile açık yazılır ya da `url_secret` ile bir secret'tan okunur. `secret` alanı `Authorization: Bearer` olarak gönderilir. Daemon `events` içindeki run değişikliklerini sırayla gönderir. `plugin:notify` adımı ise mesajını OS bildirimine, webhook'a ya da ikisine birden kendisi gönderir (`to`). Gövde JSON'dur; içindeki `text` alanını Slack, Mattermost ve Google Chat olduğu gibi gösterir. Biçim `docs/spec/workspace.md` içinde.

**Plugin kurulumu.**

- Plugin'ler yalnızca yerel bir klasörden kurulur.
- İlk kurulumda güvenlik uyarısı gösterilir: plugin işletim sistemi düzeyinde kısıtlanmaz (ADR-005).
- "Bu plugin için bir daha sorma" seçeneği vardır. Bu onay plugin `id`'si, sürümü ve plugin klasörünün tamamının hash'ine bağlıdır (2026-12-13, B-13); manifest, sürüm veya klasördeki herhangi bir dosya (ör. `index.js`, `node_modules`) değişirse uyarı yeniden gösterilir. Büyük klasörlerde hash her seferinde baştan hesaplanmaz: dosya başına boyut ve değişiklik zamanıyla `.thymbra/` içinde önbelleğe alınır, yalnızca değişen dosyalar yeniden okunur. Güven kaydı kullanıcı yapılandırma klasöründe durur.
- Uygulama notu (2026-12-15, adım 5b): Dosya başına hash önbelleği `.thymbra/` yerine kullanıcı yapılandırma klasöründe, `plugin-hashes/<workspace anahtarı>.json` içinde durur. Workspace'te dursaydı, workspace'i değiştirebilen biri plugin dosyasıyla birlikte önbelleği de değiştirip değişikliği gizleyebilirdi. Güvenilmeyen ya da değişmiş bir plugin'in adımı `needs_approval`, `what: plugin` ile bekler. `thymbra plugin trust <id>` güveni kaydeder ve bekleyen adımlar hemen sürer. `thymbra approve <run> <step>` plugin'e güvenmeden yalnızca o denemeye izin verir; `thymbra reject` adımı `reason: rejected` ile başarısız yapar. Kayıtların biçimi ve hash'in tanımı `docs/spec/workspace.md`, komutlar `docs/spec/interfaces.md` içinde.
- Uygulama notu (2026-12-19, uygulamanın Plugins sayfası): "Devre dışı bırakma" ayrı bir durum değildir; güveni geri almaktır. `thymbra plugin untrust <id>` yalnızca klasörün şimdiki hâline (`id` + sürüm + hash) ait kaydı siler. Aynı dosyalar başka workspace'lerde de güvenilmez olur, başka sürümlerin kayıtları kalır. O anda çalışan bir deneme biter, sonraki denemeler bekler. Daemon gerekmez, çünkü güven her denemenin başında okunur. `thymbra plugin rm <id>` klasörü siler. Silmeden önce plugin'i kullanan prosedürleri listeler ve terminalde sorar; `--yes` sormaz. Güven kayıtları kalır. `plugin add --dry-run [--json]` hiçbir şey kopyalamadan neyin kurulacağını gösterir.

**Run log saklama.** Varsayılan 365 gün, ayarlardan değiştirilebilir. Süresi dolan log'ları çekirdek siler (log'ların tek yazarı çekirdektir, ADR-007). Hâlâ devam eden run'ların log'ları silinmez.

**Arayüz dili.**

- Varsayılan İngilizce, ek olarak Türkçe.
- UI metinleri dil başına bir dosyada tutulur (ör. `locales/en.json`, `locales/tr.json`); yeni dil eklemek kod değişikliği gerektirmez.
- CLI çıktısı ve run log'ları v1'de İngilizcedir; log'lar veri olarak dil bağımsız kalır.
- Uygulama notu (2026-12-17, adım 9a):
  - v1 yalnızca İngilizce çıkar, Türkçe sonraki sürüme kalır.
  - UI metinleri `ui/src/locales/en.json` dosyasında durur. Yeni bir dil bir dosya eklemekle gelir ve `settings.toml`'daki `language` ile seçilir; dosyası olmayan bir dil İngilizceye düşer.
  - Çekirdeğin mesajları (doğrulama hataları, `reason`'lar) İngilizce kalır. Bunları çevirmek gerekirse çekirdeğin onlara sabit kodlar vermesi gerekir; bu ayrı bir karardır.

**Workspace düzeni.** Ekosistemdeki yaygın düzen izlenir:

| Yol | İçerik |
| --- | --- |
| `thymbra.toml` | Workspace yapılandırması (TOML, Rust ekosistemi standardı) |
| `procedures/` | Procedure dosyaları |
| `runs/` | Run log'ları (ADR-006) |
| `plugins/` | Yerel plugin klasörleri |
| `.thymbra/` | Index, önbellek, kilit dosyası; silinirse yeniden üretilir, git'e girmez |

Kullanıcıya ait ayarlar (dil, bildirimler) işletim sisteminin standart yapılandırma klasöründe durur: Linux'ta `~/.config/thymbra`, macOS'ta `~/Library/Application Support/thymbra`, Windows'ta `%APPDATA%\thymbra`.

**Uygulama notu (2026-12-20, bildirimlerin göründüğü uygulama).** Windows ve macOS bir bildirimi OS'un tanıdığı bir uygulamanın adıyla gösterir. Bu tanıtılmadığında `notify-rust`, Windows'ta PowerShell'in, macOS'ta Finder'ın kimliğini ödünç alır; bu yüzden bildirimler PowerShell'den gelmiş gibi görünüyordu. Masaüstü uygulamasının kurucusu OS'a uygulamanın kimliğini (`io.github.lazjedi.thymbra`) tanıtır: Windows'ta Başlat menüsü kısayolu `Thymbra.lnk` bu kimliği taşır, macOS'ta `Thymbra.app` paketi taşır. Daemon başlarken uygulamanın kurulu olduğunu görürse bildirimlerinde bu kimliği kullanır, böylece bildirimler Thymbra adı ve simgesiyle görünür. Uygulama kurulu değilse (yalnızca CLI ya da geliştirme derlemesi) ödünç kimlik kalır: Windows, tanımadığı bir kimlikle gelen bildirimi hiç göstermeyebilir. Uygulama kurulmadan da bu kimliği kayıt defterine yazmak düşünüldü; Laz uygulamayı kurmanın yeterli olduğuna karar verdi.

**Uygulama notu (2026-12-21, run'ları saklama süresi).** `runs.retention_days` bir run'ın bittikten sonra kaç gün saklanacağıdır (varsayılan 365, `0`: hepsi saklanır). Daemon eski run'ları açılışta ve sonra günde bir kez siler: log dosyasını, yan klasörünü ve boş kalan yıl ve prosedür klasörlerini. Bitmemiş run'lar hiç silinmez. Okunamayan bir log da silinmez, çünkü yaşı bilinemez. Her prosedür, ne kadar eski olursa olsun iki log'unu tutar, çoğu zaman bunlar aynı log'dur: biri en son biten run'ıdır, son çalışmayı gösterir; öteki zamanlayıcının kaçırılan zamanları saydığı log'dur (ADR-001), yani log'larının hesaba kattığı en geç occurrence'ı taşıyan. Elle başlatılan bir run en yeni run olabilir ama hiçbir occurrence'ı hesaba katmaz; o zaman bu iki log ayrı olur. Silme sonrasında daemon kaç run sildiğini log'a yazar, uygulama run listelerini yeniden okur (yerel HTTP'nin `runs` olayı). Uygulamanın Runs sayfası saklama süresini soluk bir notla gösterir, değiştirmez.

**Karar (2026-12-21, ikinci dil).** Laz şimdilik ikinci dil eklememeye karar verdi: Türkçe arayüz süresiz ertelendi. Uygulama yalnızca İngilizce çıkar. Dil dosyası düzeni (`locales/en.json`, `settings.toml`'daki `language`, eksik dilde İngilizceye düşmek) olduğu gibi kalır, böylece bir dil sonradan yalnızca bir dosya eklenerek gelebilir.
