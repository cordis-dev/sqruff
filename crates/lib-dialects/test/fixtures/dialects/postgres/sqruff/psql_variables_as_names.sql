CREATE DATABASE :db OWNER :owner;
CREATE SCHEMA IF NOT EXISTS :"schema" AUTHORIZATION :owner;
CREATE ROLE :"role" PASSWORD :'password';
ALTER ROLE app PASSWORD :'password';
GRANT CONNECT ON DATABASE :db TO :"role";
ALTER TABLE :schema.users OWNER TO :owner;
SELECT a[1:2], b::int FROM :schema.users;
