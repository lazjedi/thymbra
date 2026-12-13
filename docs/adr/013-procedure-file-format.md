# ADR-013 — Procedure file format

Status: Accepted (2026-12-13)

Karar: procedure dosyası YAML frontmatter + Markdown gövdedir. Her adım bir `##` başlığı ve hemen altında fenced bir `step` bloğudur. Blok içi standart YAML ile ayrıştırılır; bloğun dışındaki her şey serbest Markdown'dır.

**Örnek.**

````markdown
---
thymbra: 1
id: weekly-backup
schedule: "0 9 * * MON"
tz: Europe/Istanbul
---
# Haftalık yedek

## Yedeği onayla

```step
id: onay
executor: human
choice: [Onayla, İptal]
```

Disk doluluğu %90'ın altındaysa onayla.

## Yedeği al

```step
id: yedek
when: steps.onay.outputs.choice == "Onayla"
executor: plugin:shell
run: restic backup ~/Photos
```
````

**Kurallar.**

- Adım `id`'si zorunludur ve procedure içinde tekildir. Başlıktan türetilmez; başlığı değiştirmek koşulları ve run geçmişini bozmaz.
- Adım sırası, `step` bloklarının dosyadaki sırasıdır (ADR-011).
- Başlık, adımın insan için görünen adıdır. Başlık ile blok arasındaki ve bloktan sonraki Markdown, adımın açıklamasıdır; UI ve log bunu gösterir.
- Bir başlığın altında birden fazla `step` bloğu veya başlıksız blok doğrulama hatasıdır.
- Bilinmeyen alanlar doğrulama hatası verir; yazım hataları sessizce yok sayılmaz.
- Hatalar dosya, satır ve alan adıyla raporlanır.

**Neden.** Seçenek olarak madde işaretli alanlar (`- executor: human`) da değerlendirildi. Daha doğal görünse de kullanıcının kendi listeleriyle karışır, iç içe değerler için kendi sözdizimimizi gerektirir ve ayrıştırıcıyı kırılgan yapar. Fenced blok hazır YAML ayrıştırıcısıyla çalışır ve ayar ile açıklamayı kesin olarak ayırır.

**Sonraki adım.** Alanların tam listesi ve tipleri `docs/spec/procedure-format.md` içinde yazılır.
