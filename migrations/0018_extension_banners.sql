-- Banners that an extension shows, and who has closed which.
CREATE TABLE extension_banners (
    id           uuid PRIMARY KEY,
    extension_id text NOT NULL REFERENCES extensions (id) ON DELETE CASCADE,
    -- Both null for everyone.
    node_id      uuid REFERENCES nodes (id) ON DELETE CASCADE,
    -- The first version of the template, which stands for all of them.
    template_id  uuid REFERENCES templates (id) ON DELETE CASCADE,
    kind         text NOT NULL CHECK (kind IN ('info', 'warning', 'maintenance')),
    title        text NOT NULL CHECK (length(title) BETWEEN 1 AND 100),
    body         text NOT NULL CHECK (length(body) <= 1000),
    starts_at    timestamptz NOT NULL,
    ends_at      timestamptz NOT NULL CHECK (ends_at > starts_at),
    notify       boolean NOT NULL,
    -- The notification has been stored, which happens once for a banner.
    told         boolean NOT NULL DEFAULT false,
    CHECK (node_id IS NULL OR template_id IS NULL)
);

-- What every open page asks for: the ones that are not over.
CREATE INDEX extension_banners_ends_at_idx ON extension_banners (ends_at);
CREATE INDEX extension_banners_extension_id_idx ON extension_banners (extension_id);

CREATE TABLE banner_dismissals (
    banner_id uuid NOT NULL REFERENCES extension_banners (id) ON DELETE CASCADE,
    user_id   uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    PRIMARY KEY (user_id, banner_id)
);

CREATE INDEX banner_dismissals_banner_id_idx ON banner_dismissals (banner_id);
