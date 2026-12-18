# ADR-015 — Value interpolation

Status: Accepted (2026-12-13)

Karar: run girdileri, önceki adımların çıktıları ve secret'lar adım alanlarına `${{ … }}` referansıyla aktarılır. Referans bir ifade değil, yalnızca bir yoldur. Değerler shell'e komut metni olarak değil, tek bir argüman ya da ortam değişkeni olarak geçer.

**Context.** Spec'ler `inputs`, `outputs` ve `secrets` tanımlıyordu, ama bunları bir adımın `run`, `with` veya ortamına sokmanın yolu yoktu. Bu hâliyle hiçbir procedure parametre alamazdı. Değeri komut metnine yapıştırmak ise shell injection'a ve secret'ın süreç listesinde görünmesine (ADR-008) yol açar.

**Options.**

- A) Metin şablonu (Jinja, Handlebars): güçlü, ama döngü ve koşul getirir (ADR-011'e aykırı) ve injection'a açıktır.
- B) Yalnızca ortam değişkeni: güvenli, ama `plugin:http` gibi yerleşik adımlarda ve shell'siz komutlarda kullanışsız.
- C) Yol referansı (`${{ inputs.x }}`), nereye girebileceği alan bazında sınırlı.

**Decision.** C.

Referans adları:

| Referans | Değer |
| --- | --- |
| `inputs.<name>` | Run girdisi |
| `steps.<id>.outputs.<key>` | Yukarıdaki bir adımın çıktısı |
| `secrets.<name>` | Secret değeri (kısıtlı, aşağıya bakın) |
| `run.id`, `run.scheduled_for` | Run kimliği ve planlanan an (UTC, RFC 3339) |

Nereye girebilir:

| Alan | `inputs`, `steps`, `run` | `secrets` |
| --- | --- | --- |
| `run` (`shell: false`, varsayılan) | Evet. Komut önce argümanlara bölünür, sonra değer yerleştirilir; değer hangi karakteri içerirse içersin tek bir argümanın parçası kalır | Hayır: komut satırı argümanı süreç listesinde görünür (ADR-008) |
| `run` (`shell: true`) | Hayır, doğrulama hatası. Değerler `env` ile verilir ve komutta `$NAME` diye kullanılır | Hayır |
| `env` | Evet | Evet |
| `with` (yerleşik plugin'ler: `http`, `notify`, `git`) | Evet | Evet; çekirdek kendisi kullanır ve log'da maskeler |
| `with` (harici MCP plugin'leri) | Evet | Hayır; harici plugin secret'ı yalnızca manifest'teki `secret_env` ile alır (ADR-005, ADR-008) |
| Bir adımın açıklaması (agent'ın görev metni; UI'da kişiye gösterilen metin) | Evet | Hayır |

Kurallar:

- Referans yalnızca kendinden önceki adımlara bakabilir (ADR-011). Bilinmeyen veya sonraki bir adıma bakan referans doğrulama hatasıdır.
- `secrets.<name>`, adımın `secrets` listesinde olmalıdır; liste de procedure tavanının içinde kalmalıdır (ADR-004).
- Çalışma anında değer yoksa (adım atlanmış, anahtar üretilmemiş) adım çalışmaz ve `failed` olur, `reason: missing_value`. `when:` koşullarındaki `false` kuralı (ADR-011) burada uygulanmaz: eksik bir argümanla çalışmak sessiz bir hata olur.
- Sayı ve bool metne çevrilir; liste ve map JSON olarak yazılır.
- `$${{` yazmak, `${{` metnini olduğu gibi bırakır.
- Log'a referanslı alanın şablon hâli ve yerleştirilmiş hâli yazılır; secret değerleri `***` olarak maskelenir (ADR-008).

**Consequences.**

- Shell'siz çalışma varsayılan kalır ve injection riski yapı gereği kapanır.
- `shell: true` gereken (boru, yönlendirme) komutlar biraz daha uzun yazılır: değerler `env` ile verilir.
- Sözdizimi GitHub Actions'a benzer; birçok kullanıcı tanır. Fark: içinde ifade yoktur, yalnızca yol vardır.

**Uygulama notu (2026-12-15, adım 6b).** `plugin:notify` için `with` içinde secret yasaktır; bu, yukarıdaki tablonun yerleşik plugin'ler satırını daraltır. Bir bildirim ekranda gösterilir, webhook'a gider ve daemon log'una yazılır; secret'ın orada işe yaradığı bir durum yoktur. `plugin:http` için secret'lar `with` içinde kullanılabilir (örneğin `Authorization` başlığında); çekirdek onları kendisi kullanır ve log'da maskeler.

**Uygulama notu (2026-12-18, adım 9d-3).** Tablonun son satırı agent adımından her adıma genişledi. UI bir adımın açıklamasını ve `approval: before` kapısında çalışacak olanı (`run`, `tool`, `with`, `env`) değerleri yerleştirilmiş olarak gösterir; onaylayan kişi gerçekte çalışacak komutu görür. Bilinmeyen değerler (henüz çalışmamış bir adımın çıktısı) ve secret'lar yazıldığı gibi kalır. Açıklama ekranda gösterildiği için secret içeremez; doğrulayıcı her adımın açıklamasını bu tabloya göre denetler.

**Uygulama notu (2026-12-16, adım 6c).** `plugin:git` için `with` içinde secret yalnızca `token` alanında kullanılabilir. Diğer alanlar (commit mesajı, yollar, uzak depo, dal) depoya, geçmişine veya çıktı dosyasına gider. `plugin:git` adımında `env` de yoktur: git'i çekirdek kendisi, kendi ortamıyla başlatır.
