# What the language decides

Short answers to questions that data languages answer differently, and the reason for each. The tests hold Quartile to them.

| Question | Answer | Why |
|---|---|---|
| Can a value be missing? | Only if its type has a `?`, and then the script has to say what missing means before it calculates with it. | A gap that nobody noticed is the most common wrong result. |
| What do `sum` and `mean` do with missing values? | They do not take a column that may have any. Use `drop missing` or `??` first. | Leaving rows out is a decision. |
| Does anything equal `missing`? | `==` cannot be used for it; write `is missing`. | In SQL, `= null` is never true and gives no error. |
| Where do missing values go in a `sort`? | To the end, in both directions. | They are neither the largest nor the smallest. |
| Is a group of missing values a group? | Yes. `is unique` also counts two missing values as the same. | Rows should not disappear in a `group`. |
| What if a whole number gets too large? | The script stops. | Going on with a wrong number is worse. |
| What if a float gets too large? | It becomes `inf`, which sorts as the largest value and can be saved to CSV and read again. JSON has no such number, so there it is `null`. A whole number cannot be made from it. | It is how floats work everywhere, and it stays visible. |
| What about `sqrt(-1.0)`, or `inf - inf`? | There is no answer, so it is missing. | |
| What about a division by zero? | The script stops, also for floats. | It is nearly always a mistake in the data. |
| Is `7 / 2` a whole number? | No, `/` always gives a float: `3.5`. `//` rounds down: `-7 // 2` is `-4`. | |
| What is the quantile between two values? | In proportion, so `quantile(x, 0.5)` of 1 and 2 is `1.5`. | It is what pandas, NumPy and Excel do, and `median` does the same. |
| How does `round` treat a half? | It rounds away from zero: `round(2.5)` is `3`. | That is how people round. |
| Is `007` a number? | No, it stays text, as the zeros would be lost. | Postal codes and product codes look like that. |
| Can floats be a key in `group` or `join`? | No. | Two floats that look the same may not be. |
| What if several rows match in a `join`? | Each match gives a row. `expect one` stops instead. | Both are useful, and only you know which one you meant. |
| What if the other table of a `join` has the `latest` day twice? | Its last row counts. | A correction usually comes later in a file. |
| Can 5 km and 3 miles be added? | Not before one is converted with `as`. | A conversion that nobody asked for is hard to see. |
| What unit has the `100` in `price > 100`? | That of `price`. Only numbers that are written out adapt like this, not columns or variables. | It is short, and you see both sides. |
| Do capital letters matter? | Yes: `Lima` and `lima` are two values. `lower` and `upper` follow Unicode, and `lower(city, "tr")` uses the Turkish pairs İ i and I ı. `inspect` shows values that differ only in this. | |
| Which order do texts have? | That of their characters in Unicode, so `Zebra` comes before `apple`. | It is the same on every computer. |
| Do times have a time zone? | No. Times with a zone in a file become UTC, and `to_zone` and `to_utc` change between UTC and what clocks show. | One kind of time is enough to calculate with. |
| What is 02:30 on the night when clocks skip it or show it twice? | `to_utc` gives missing. | Both answers of other tools are a guess. |
| Is `03/04/2026` in March or in April? | It stays text until the script says `day: date "day/month/year"`. The same goes for `1,234`. | No rule is right for all files, and a wrong one gives numbers that look fine. |
| What if a file is not UTF-8? | The script does not start until it names the encoding. Only a mark at the start of the file counts as an answer. | Every byte is a letter in most old encodings, so a wrong one is not seen by the program. |
| Do days without a row show up in a `group`? | No, only after `complete`, and their values are missing, not 0. | No sales and no data are not the same. |
| Is a rule of `expect` checked before the script runs? | No, while it runs, and only for the rows that get there. `--rules` shows how many. | The compiler cannot know values without reading them. |
| What if a file changes while a script reads it? | The script stops. | Half old and half new rows are wrong in a way that nobody sees. |
| What if there is not enough memory for a `sort`? | It goes on with a temporary file on disk. Other steps on whole tables need the memory, and the script stops with a message that names the step. | |
| Is the same script always the same result? | Yes, with any number of cores. Only the last digits of sums of floats can change, if the same rows come in another way, such as from another file format or after a new version of Quartile. | The order in which floats are added changes the last digits, so that order does not depend on the computer. |
