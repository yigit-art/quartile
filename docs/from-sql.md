# Quartile for SQL users

Every example uses these tables. The tests run each pair of examples on the same data, in SQLite and in Quartile, and compare
the results.

```quartile
let orders = load "orders.csv"
let cities = load "cities.csv"
```

Your tables are in a database? Quartile reads them from there: `load "shop.sqlite" table "orders"`, or
`load "postgres://ada@db.example.com/shop" query "select ..."`. The [guide](guide.md#databases) has the details.

## What is different

- **Steps run in the order in which you write them.** SQL is written `select ... from ... where ... group by ...`, but
  starts with `from`. In Quartile, the table comes first, and each step takes what the one before it gives.
- **Names work everywhere.** A column that you add with `derive` can be used in the next step, and in the same one. There is no need to
  repeat an expression or to wrap a query in another one.
- **There is no `NULL` logic.** In SQL, `discount <> 0.1` quietly leaves out the rows without a discount. In Quartile, a column
  with gaps has a type such as `float?`, and the script does not compile until you say what a gap means.
- **Errors come before anything runs.** The script is checked against the columns and types of the data, so a typo in the last step shows
  up at once.
- **It does not change your tables.** There is no `insert` or `update`. A pipeline gives a new table, which you can `show` or
  `save` as a file.

## Choose rows and columns

```sql
select * from orders limit 3;
select city, price from orders where price > 5 and city <> 'Lima';
select product as item from orders;
```

```quartile
orders |> take 3 |> show
orders |> where price > 5 and city != "Lima" |> select city, price |> show
orders |> rename item = product |> select item |> show
```

Compare with each value for `in`, and use functions for `like`:

```sql
select * from orders where city in ('Lima', 'Osaka');
select * from orders where product like 'co%';
select * from orders where price between 4 and 12;
```

```quartile
orders |> where city in ["Lima", "Osaka"] |> show
orders |> where starts_with(product, "co") |> show
orders |> where price >= 4 and price <= 12 |> show
```

`ends_with` and `contains` are for `'%fee'` and `'%off%'`.

## Calculate

```sql
select *, price * quantity as paid from orders;
select *, case when quantity > 5 then 'large' else 'small' end as size from orders;
select * from (select *, price * quantity as paid from orders) where paid > 30;
```

```quartile
orders |> derive paid = price * quantity |> show
orders |> derive size = if quantity > 5 { "large" } else { "small" } |> show
orders |> derive paid = price * quantity |> where paid > 30 |> show
```

`/` always gives a number with decimals, so `3 / 2` is 1.5; `3 // 2` is 1, as in many databases.

## Dates and times

Every database has its own words for these. In PostgreSQL:

```postgresql
select * from visits where came >= '2026-03-01' and extract(hour from came) < 12;
select date_trunc('hour', came) as hour, count(*) as n from visits group by 1;
select came + interval '1 month' as next from visits;
```

```quartile
let visits = table { came = [@2026-03-01 08:15, @2026-03-01 17:40] }
visits |> where came >= @2026-03-01 and hour(came) < 12 |> show
visits |> derive hour = hour_start(came) |> group hour { n = count() } |> show
visits |> derive next = add_months(came, 1) |> show
```

## Missing values

```sql
select *, coalesce(discount, 0.0) as rate from orders;
select * from orders where discount is null;
select * from orders where discount is not null;
select * from orders where discount < 0.15;
```

```quartile
orders |> derive rate = discount ?? 0.0 |> show
orders |> where discount is missing |> show
orders |> drop missing discount |> show
orders |> drop missing discount |> where discount < 0.15 |> show
```

Aggregates in SQL leave out missing values without a word. Quartile asks for it: `avg(discount)` is `drop missing discount` and
then `mean(discount)`.

## Sort

```sql
select * from orders order by city, price desc limit 5;
```

```quartile
orders |> sort city, -price |> take 5 |> show
```

Missing values come last in both directions. Databases do not agree on that.

## Group

```sql
select city, count(*) as orders, sum(price) as income, count(distinct product) as products
from orders group by city;
select product, avg(price) as price from orders where quantity > 1 group by product having count(*) > 1;
select count(*) as n, max(price) as highest from orders;
select distinct city from orders;
```

```quartile
orders |> group city { orders = count(), income = sum(price), products = distinct(product) } |> show
orders
    |> where quantity > 1
    |> group product { price = mean(price), n = count() }
    |> where n > 1
    |> drop n
    |> show
orders |> summarize { n = count(), highest = max(price) } |> show
orders |> select city |> distinct |> show
```

`having` is a `where` after the group. The columns that you group by are always in the result.

## Join

```sql
select * from orders join cities using (city);
select * from orders left join cities using (city);
select * from orders left join cities using (city) where country is null;
```

```quartile
orders |> join cities on city |> show
orders |> left_join cities on city |> show
orders |> left_join cities on city |> where country is missing |> show
```

If the columns have different names, `rename` one first. After a `left_join`, the compiler knows that the new columns may be
missing. With `expect one` at the end, such as `left_join cities on city expect one`, the script stops if a city is in the other
table twice, which would otherwise repeat orders.

What a foreign key and a unique key promise in a database, `orders |> expect city in cities, order is unique` checks for a file.

For the latest rate that is not after an order, which SQL writes with a `lateral` join or, in some databases, `asof join`:

```quartile
let rates = load "rates.csv"
orders |> left_join rates on currency, latest day |> show
```

## Look at other rows

```sql
select *,
    sum(price) over (partition by city order by "order") as so_far,
    lag(price) over (partition by city order by "order") as before,
    rank() over (partition by city order by price desc) as place,
    price / sum(price) over (partition by city) as share
from orders;
```

```quartile
orders
    |> sort order
    |> window city {
        so_far = running_sum(price)
        before = previous(price)
        place = rank(-price)
        all = sum(price)
    }
    |> derive share = price / all
    |> drop all
    |> show
```

The best row of each group needs no second query around it:

```sql
select * from (
    select *, row_number() over (partition by city order by price desc) as place from orders
) where place = 1;
```

```quartile
orders |> sort -price |> window city { place = row_number() } |> where place == 1 |> show
```

## Name a step

What is a common table expression in SQL is a variable:

```sql
with totals as (select city, sum(price) as income from orders group by city)
select * from orders join totals using (city) where income > 20;
```

```quartile
let totals = orders |> group city { income = sum(price) }
orders |> join totals on city |> where income > 20 |> show
```

Steps that you need more than once become a function:

```quartile
fn best(t: table, n: int) -> table {
    t |> sort -price |> take n
}

orders |> best(3) |> show
orders |> where city == "Lima" |> best(1) |> show
```

## What SQL does not have

```quartile
orders |> pivot city by product { sum(price) } |> show
orders |> group city { income = sum(price) } |> bars income by city
orders |> compare price by product |> show
orders |> save "out.parquet"
```

`pivot` finds out by itself which columns it makes, and `compare` tests whether the groups really differ. The
[guide](guide.md) has all steps.

## When to stay with SQL

A database keeps data safe while many people change it, and finds a few rows among billions with an index. Quartile reads the
rows it is given and has neither. There is no `union` yet, no full or right join, and a join needs equal values or the
`latest` before, not conditions such as `a.day < b.day`. Leave those to a `query`, and take it from there.
