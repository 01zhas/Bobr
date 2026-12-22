-- Synthetic data for the reference screens. src/data.rs computes the same rows.
CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT NOT NULL, city TEXT);
CREATE TABLE orders (
    id INTEGER PRIMARY KEY,
    customer TEXT NOT NULL,
    city TEXT NOT NULL,
    amount NUMERIC(12, 2) NOT NULL,
    created TEXT NOT NULL,
    note TEXT
);
CREATE INDEX orders_city ON orders (city);
CREATE VIEW orders_by_city AS SELECT city, count(*) AS cnt FROM orders GROUP BY city;
WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 100000)
INSERT INTO orders
SELECT i,
       'Клиент ' || i,
       CASE i % 5 WHEN 0 THEN 'Алматы' WHEN 1 THEN 'Астана' WHEN 2 THEN 'Berlin' WHEN 3 THEN '東京' ELSE 'São Paulo' END,
       (i * 37 % 100000) / 100.0,
       printf('2026-%02d-%02d %02d:%02d:00', i % 12 + 1, i % 28 + 1, i % 24, i % 60),
       CASE WHEN i % 7 = 0 THEN NULL WHEN i % 11 = 0 THEN '' ELSE 'Заметка № ' || i END
FROM n;
INSERT INTO customers SELECT id, customer, city FROM orders WHERE id <= 1000;
