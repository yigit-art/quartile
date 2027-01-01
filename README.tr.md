# Quartile

**Betiğini çalıştırmadan önce gerçek verinle karşılaştıran, derlenen bir veri dili.**

[English](README.md) | Türkçe

> [!WARNING]
> Quartile çok yeni bir proje. Dil değişecek; önemli işler için henüz hazır değil.

![Bir betik çalıştırılıyor ve Quartile, bazı satırlarda indirim olmadığı için baştan duruyor. Betik düzeltilince grafik çıkıyor.](docs/demo.svg)

Çoğu veri aracında yanlış yazılmış bir sütun adı uzun bir işin ortasında hata verir, eksik değerler de
ortalamaları sessizce değiştirir. Quartile önce veriye bakar. CSV dosyandaki sütunlar, türleri ve eksik
değerleri tür sisteminin parçasıdır:

```
load "people.csv"
    |> where age > 30
    |> show
```

Bu betik çalışmaz. Derleyici, 5 satırdan 1'inde `age` olmadığını söyler ve ne yapabileceğini gösterir:
`age ?? 0` ile bir değer ver ya da `|> drop missing age` ile o satırları çıkar. Karar senin; ondan sonra
betik makine koduna derlenir.

## Dene

**[Tarayıcında dene](https://yigit-art.github.io/quartile/)**, hiçbir şey kurman gerekmez. Kurmak istersen:

```sh
# Linux ve macOS
curl -fsSL https://raw.githubusercontent.com/yigit-art/quartile/main/install.sh | sh
```

```powershell
# Windows, PowerShell içinde
irm https://raw.githubusercontent.com/yigit-art/quartile/main/install.ps1 | iex
```

Sonra:

```sh
quartile new merhaba && cd merhaba
quartile run main.qtl
```

- **Makine kodu.** Satır satır işleyen adımlar tek döngüde birleşir ve bütün çekirdeklerde çalışır.
- **Önce hata, sonra sonuç.** Yanlış sütun adı, karışan türler ve unutulan eksik değerler derleme hatasıdır.
- **Satırların nereye gittiği görünür.** `quartile run --trace` her adımın kaç satır bıraktığını yazar.
- **Önce dosyadaki sorunları gör.** `quartile inspect dosya.csv` eksik ve tekrarlı değerleri, diğerlerinden
  çok uzak sayıları, metin olarak yazılmış sayıları ve aynı şeyin farklı yazımlarını listeler.
- **Dosyalar bellekten büyük olabilir.** Büyük dosyalar parça parça, yalnızca gereken sütunlarıyla okunur. 650 milyon
  satırı (19 GB) süzüp gruplamak 4 çekirdekli bir bulut makinesinde 112 saniye ve 0,5 GB bellek tuttu.
- **Sık kullanılan istatistikler birer adım.** `correlate`, `regress` ve `compare` (A/B testi) güven aralıklarıyla
  tablo verir; sonuçlar SciPy ve statsmodels ile karşılaştırılır.
- **CSV, Excel, JSON ve Parquet.** Hepsi aynı şekilde denetlenir; `save` de hepsini yazar. Dosya bir web adresinde de olabilir: `load "https://..."`.
- **Kendi adımların.** Bir fonksiyon tablo alıp tablo verebilir ve diğer adımlar gibi kullanılır.
- **Kurulum istemeyen programlar.** `quartile build rapor.qtl`, Quartile kurulu olmayan bilgisayarda da çalışan tek
  bir dosya üretir.
- **Not defterleri.** `quartile jupyter` onu Jupyter'e ekler; tablolar, grafikler ve öneriler [not defterinde](docs/guide.md#notebooks) çıkar.
- **Python ile çalışır.** [`quartile.run(script, orders=df)`](python/README.md) pandas ve Polars tablolarını alır ve
  sonucu yine tablo olarak verir.
- **Birikimli toplam ve özet tablolar.** `window` her satıra hareketli ortalama, sıra numarası ya da önceki satırı ekler;
  `pivot` yeni sütunların adını program çalışmadan bilir.
- **Grafikler de var.** `bars`, `histogram` ve `plot` terminalde çizer ya da SVG olarak kaydeder.
- **Paylaşılacak raporlar.** `quartile report dosya.qtl`, tabloları, grafikleri ve yazıları tek bir HTML sayfasında toplar.
- **Veri elinde olmadan kontrol.** `quartile schema` dosyaların sütunlarını ve türlerini yazar; program bu dosyayla, veri
  olmadan da denetlenir.
- **Testler dilin içinde.** `test` blokları yaz, `quartile test` ile çalıştır.

Başlamak için tarayıcıda çalışan [on kısa ders](https://yigit-art.github.io/quartile/learn.html) var (İngilizce). Gerçek verilerle yapılmış [altı örnek analiz](https://yigit-art.github.io/quartile/gallery.html) de var.
Dilin tamamı [rehberde](docs/guide.md), hız ölçümleri [İngilizce README'de](README.md#speed), katkı için
yapılacaklar [CONTRIBUTING.md](CONTRIBUTING.md) dosyasında.

## Nasıl denetleniyor?

Sonuçlar otomatik testlerle ve rastgele tablolarda pandas ile karşılaştırılarak denetleniyor. Kodu inceleyip görüş
bildirmen çok değerli.
