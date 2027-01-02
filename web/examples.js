const people = `name,age,city,joined
Ada,36,London,2024-03-01
Bora,,Izmir,2025-11-20
Chen,29,Taipei,2026-01-15
Dee,41,Izmir,2023-07-09
Eve,29,Oslo,2026-02-28
`;

const orders = `order,day,city,product,price,quantity,discount
1,2026-01-05,Istanbul,tea,4.50,10,
2,2026-01-17,Lima,coffee,12.00,2,0.10
3,2026-01-30,Nairobi,coffee,11.50,4,
4,2026-02-02,Istanbul,coffee,12.50,1,0.20
5,2026-02-14,Lima,tea,4.00,6,
6,2026-02-27,Osaka,tea,6.00,3,0.05
7,2026-03-03,Nairobi,tea,3.50,12,0.10
8,2026-03-19,Osaka,coffee,14.00,2,
`;

const visitors = `visitor,variant,seconds,pages,bought
1,B,68.8,4,true
2,A,54.1,2,true
3,B,99.7,7,false
4,A,29.0,1,true
5,B,119.1,9,false
6,A,85.7,5,true
7,B,46.9,1,false
8,A,51.2,4,true
9,B,74.9,5,false
10,A,76.7,6,true
11,B,90.5,6,true
12,A,99.6,8,true
13,B,128.5,9,true
14,A,74.2,5,false
15,B,130.8,9,true
16,A,115.9,8,true
17,B,83.1,5,true
18,A,122.3,8,false
19,B,72.5,5,false
20,A,51.6,3,false
21,B,89.2,4,false
22,A,115.2,8,true
23,B,85.2,6,false
24,A,68.2,4,false
25,B,57.7,2,true
26,A,53.4,4,true
27,B,61.5,3,true
28,A,43.8,2,false
29,B,82.1,5,true
30,A,54.8,5,true
31,B,63.3,3,false
32,A,33.9,2,true
33,B,78.2,4,true
34,A,48.9,3,true
35,B,34.2,1,true
36,A,92.7,6,false
37,B,45.9,2,false
38,A,44.0,2,true
39,B,39.1,1,false
40,A,20.3,1,false
41,B,72.1,4,false
42,A,76.9,5,false
43,B,102.9,7,true
44,A,103.6,8,false
45,B,41.7,1,false
46,A,105.5,7,false
47,B,117.8,8,true
48,A,121.0,9,true
49,B,67.6,4,true
50,A,89.1,6,false
51,B,117.3,7,false
52,A,28.3,1,false
53,B,34.3,2,true
54,A,60.8,3,true
55,B,120.5,8,false
56,A,108.1,9,true
57,B,79.8,5,true
58,A,81.8,5,false
59,B,89.5,4,true
60,A,79.7,5,false
`;

export const examples = [
  {
    name: "Catch a missing value",
    files: { "people.csv": people },
    script: `# One person in people.csv has no age, so this does not run.
# Change \`age\` to \`(age ?? 0)\`, or add \`|> drop missing age\`
# as the first step, and run it again.

load "people.csv"
    |> where age > 30
    |> show
`,
  },
  {
    name: "Compare two groups",
    files: { "visitors.csv": visitors },
    script: `# An A/B test: do visitors stay longer on version B of a page?

let visitors = load "visitors.csv"

visitors |> compare seconds by variant |> show

# People who open more pages stay longer. With that taken into account,
# the difference between the versions is much clearer.
visitors
    |> derive is_b = variant == "B"
    |> regress seconds on pages, is_b
    |> show
`,
  },
  {
    name: "Draw charts",
    files: { "orders.csv": orders, "visitors.csv": visitors },
    script: `# Charts are drawn with characters. Add \`to "chart.svg"\` after one
# to get an image instead.

load "orders.csv"
    |> group city { income = sum(price * quantity) }
    |> sort -income
    |> bars income by city

let visitors = load "visitors.csv"
visitors |> histogram seconds
visitors |> plot seconds by pages
`,
  },
  {
    name: "Group and summarize",
    files: { "orders.csv": orders },
    script: `# Which cities bring in the most money?

fn total(price: float, quantity: int, discount: float) -> float {
    price * quantity * (1 - discount)
}

let orders = load "orders.csv"

orders
    |> derive paid = total(price, quantity, discount ?? 0.0)
    |> group city {
        orders = count()
        revenue = sum(paid)
        typical = median(paid)
    }
    |> sort -revenue
    |> show

let best = orders |> compute max(price)
print("highest price:", best)

test "a discount lowers the price" {
    assert total(10.0, 2, 0.5) == 10.0
}
`,
  },
  {
    name: "Running totals and pivot tables",
    files: { "orders.csv": orders },
    script: `# How does each city grow, and what sells where?

let orders = load "orders.csv"

orders
    |> sort day
    |> window city {
        number = row_number()
        so_far = running_sum(quantity)
        before = previous(quantity)
        all = sum(quantity)
    }
    |> derive share = quantity / all, more = quantity > (before ?? 0)
    |> select city, day, quantity, number, so_far, before, more, share
    |> show

# One column for each product. The compiler finds their names in the file.
orders
    |> pivot city by product { sum(quantity) }
    |> show
`,
  },
  {
    name: "Work with dates",
    files: { "orders.csv": orders },
    script: `# Sales by month, and what is sold on weekends

let orders = load "orders.csv"

orders
    |> derive month = month_start(day)
    |> group month { orders = count(), last = max(day), items = sum(quantity) }
    |> show

orders
    |> where weekday(day) >= 6
    |> derive due = day + 14
    |> select day, due, city, product
    |> show
`,
  },
  {
    name: "Join two tables",
    files: { "orders.csv": orders },
    script: `# Turn on "Show where rows go" to see which rows found no match.

let countries = table {
    city = ["Istanbul", "Lima", "Osaka"]
    country = ["Turkey", "Peru", "Japan"]
}

load "orders.csv"
    |> join countries on city
    |> group country, product { items = sum(quantity) }
    |> sort country, -items
    |> show
`,
  },
  {
    name: "Units and the rate of that day",
    files: {
      "sales.csv": "id,day,amount,weight\n1,2026-01-02,120,2.5\n2,2026-01-06,80,1.2\n3,2026-01-09,200,4.0\n",
      "rates.csv": "day,rate\n2026-01-01,42.9\n2026-01-05,43.1\n2026-01-08,43.4\n",
    },
    script: `# A rate is only there on some days. \`latest\` takes the last one before each sale.
let rates = load "rates.csv" |> units rate: TRY/USD

load "sales.csv"
    |> units amount: USD, weight: kg
    |> join rates on latest day
    |> derive lira = amount * rate, per_pound = amount / (weight as pound)
    |> show

# Try it: \`derive wrong = amount + weight\` is an error before anything runs.
`,
  },
  {
    name: "Loops and functions",
    files: {},
    script: `fn fib(n: int) -> int {
    if n < 2 { n } else { fib(n - 1) + fib(n - 2) }
}

for i in 0..15 {
    if i % 5 == 0 { print("fib", i, "=", fib(i)) }
}

# Division by zero stops the program instead of giving a wrong number.
let zero = fib(0)
print(1 / zero)
`,
  },
];
