CREATE SCHEMA "Sales";
CREATE SCHEMA obsolete;
CREATE TABLE obsolete.parent (id int PRIMARY KEY, other int);
CREATE TABLE obsolete.child (id serial PRIMARY KEY, parent int REFERENCES obsolete.parent);
ALTER TABLE obsolete.parent ADD FOREIGN KEY (other) REFERENCES obsolete.child (id);
CREATE SEQUENCE "Sales".order_no;
CREATE TABLE "Sales"."Order" (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    "Total" numeric(10,2),
    number bigint DEFAULT nextval('"Sales".order_no'),
    note text,
    legacy serial,
    doubled numeric(14,2) GENERATED ALWAYS AS ("Total" * 2) STORED
);
CREATE INDEX line_order ON "Sales"."Order" (number);
CREATE FUNCTION public.twice(x numeric) RETURNS numeric LANGUAGE sql AS 'SELECT x + x';
CREATE VIEW public.z_totals AS SELECT id, "Total" AS total FROM "Sales"."Order";
CREATE VIEW public.a_big_totals AS SELECT * FROM public.z_totals WHERE total > 100;
CREATE VIEW public.stale AS SELECT legacy FROM "Sales"."Order";
GRANT UPDATE ON "Sales"."Order" TO reader;
