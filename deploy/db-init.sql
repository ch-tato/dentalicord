-- One-time cluster setup, run as the PostgreSQL superuser:
--   psql -v owner_password=... -v app_password=... -f deploy/db-init.sql
-- Creates the two roles and the database. Safe to run again.
\set ON_ERROR_STOP on

SELECT format('CREATE ROLE dentalicord_owner LOGIN PASSWORD %L', :'owner_password')
WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'dentalicord_owner') \gexec

SELECT format('CREATE ROLE dentalicord_app LOGIN PASSWORD %L', :'app_password')
WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'dentalicord_app') \gexec

SELECT 'CREATE DATABASE dentalicord OWNER dentalicord_owner'
WHERE NOT EXISTS (SELECT FROM pg_database WHERE datname = 'dentalicord') \gexec
