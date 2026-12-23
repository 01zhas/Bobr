-- Data of app-benchmark-pg.sh: 100 000 rows of 10 columns and 200 more tables for the tree
DROP DATABASE IF EXISTS bobr_bench;
CREATE DATABASE bobr_bench;
\c bobr_bench
CREATE TABLE grid AS SELECT 'K'||lpad((i*7919 % 100003)::text,8,'0') code, CASE WHEN i%20=0 THEN NULL ELSE 'name '||(i*17%500) END "name",
 ((i*7907::bigint % 2000000 - 1000000)/100.0)::numeric(12,2) amount, to_timestamp(1700000000 + i*7919::bigint % 10000000)::timestamp created,
 'text '||(i*13%99991) c5, 'more '||(i*29%99991) c6, i*37::bigint%100003 c7, (i*1.5)::double precision c8, NULL::text c9, 'tail '||i note
 FROM generate_series(0,99999) i;
DO $$ BEGIN FOR n IN 1..200 LOOP EXECUTE format('CREATE TABLE item_%s(id int primary key, title text, price numeric, made date)', lpad(n::text,3,'0')); END LOOP; END $$;
ANALYZE;
