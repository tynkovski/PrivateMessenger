-- PQXDH: Kyber prekey carried alongside a device's EC keys.
ALTER TABLE device_keys ADD COLUMN kyber_prekey_id BIGINT;
ALTER TABLE device_keys ADD COLUMN kyber_prekey TEXT;
ALTER TABLE device_keys ADD COLUMN kyber_prekey_sig TEXT;
