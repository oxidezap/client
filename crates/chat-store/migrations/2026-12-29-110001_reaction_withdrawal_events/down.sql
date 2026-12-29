DROP TRIGGER expire_reaction_withdrawals;
ALTER TABLE reactions ADD COLUMN withdrawal_id TEXT;
UPDATE reactions SET withdrawal_id = (
    SELECT MAX(event_id) FROM reaction_withdrawals w
    WHERE w.device_id = reactions.device_id AND w.chat_jid = reactions.chat_jid
        AND w.msg_id = reactions.msg_id AND w.sender_jid = reactions.sender_jid
        AND w.second_ms = reactions.ts_ms - reactions.ts_ms % 1000
);
DROP TABLE reaction_withdrawals;
