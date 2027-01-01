import time
from pathlib import Path
import duckdb

data = Path(__file__).parent / "data"
db = duckdb.connect()
t = time.perf_counter()
db.execute(f"create table sales as from read_csv('{data}/sales.csv')")
print(f"load     {(time.perf_counter() - t) * 1000:8.0f} ms")

t = time.perf_counter()
db.execute(f"""copy (
    select country, count(*) as n, sum(paid) as revenue, avg(paid) as average, max(paid) as top
    from (select country, price * quantity * (1 - discount) * if(price * quantity > 1000, 0.98, 1) as paid
          from sales where quantity > 2 and price < 450)
    where paid > 50 group by country order by revenue desc
) to '{data}/duckdb_country.csv'""")
print(f"country  {(time.perf_counter() - t) * 1000:8.0f} ms")

t = time.perf_counter()
db.execute(f"""copy (
    select customer, sum(price) as spent, count(*) as orders
    from sales group by customer order by spent desc, customer limit 100
) to '{data}/duckdb_customer.csv'""")
print(f"customer {(time.perf_counter() - t) * 1000:8.0f} ms")
