# Gallery

Short scripts that answer a question with real, open data. Each link in the first column opens the page that
`quartile report` made from the script.

| | Script | Uses |
|---|---|---|
| [Can you tell a penguin's weight from its flippers?](https://yigit-art.github.io/quartile/gallery/penguins.html) | [penguins.qtl](penguins.qtl) | `plot`, `regress`, `compare` |
| [How much warmer is it?](https://yigit-art.github.io/quartile/gallery/warming.html) | [warming.qtl](warming.qtl) | `window`, `join`, `correlate` |
| [How does carbon dioxide change over a year?](https://yigit-art.github.io/quartile/gallery/seasons.html) | [seasons.qtl](seasons.qtl) | moving averages, dates |
| [Where does the number of people grow?](https://yigit-art.github.io/quartile/gallery/population.html) | [population.qtl](population.qtl) | `pivot`, `window` |
| [When should you fly to be on time?](https://yigit-art.github.io/quartile/gallery/delays.html) | [delays.qtl](delays.qtl) | missing values, `median`, `rank` |
| [How old are the planes?](https://yigit-art.github.io/quartile/gallery/planes.html) | [planes.qtl](planes.qtl) | your own functions, tests, `histogram` |

Run one yourself:

```sh
quartile run examples/gallery/delays.qtl
quartile report examples/gallery/delays.qtl
```

A new one is welcome: a question, a script, and data that may be shared, of at most 300 KB.

## The data

The files in `data/` are parts of these, with simpler column names. The licenses of Quartile do not cover them.

| File | Source | License |
|---|---|---|
| `penguins.csv` | Dr. Kristen Gorman and the Palmer Station, Antarctica LTER, from [palmerpenguins](https://github.com/allisonhorst/palmerpenguins) | CC0 |
| `temperature.csv` | NASA Goddard Institute for Space Studies, GISTEMP, from [datasets/global-temp](https://github.com/datasets/global-temp) | public domain; package CC BY 4.0 |
| `co2.csv` | NOAA Global Monitoring Laboratory, with early measurements by the Scripps Institution of Oceanography, from [datasets/co2-ppm](https://github.com/datasets/co2-ppm) | public domain |
| `population.csv` | World Bank, World Development Indicators, from [datasets/population](https://github.com/datasets/population): countries only, every tenth year, with the region of each from [datasets/country-codes](https://github.com/datasets/country-codes) | CC BY 4.0 |
| `flights.csv`, `airlines.csv`, `planes.csv` | US Bureau of Transportation Statistics and the FAA, from [nycflights13](https://github.com/tidyverse/nycflights13): one week, and makers of at least 8 planes | CC0 |
