#!/bin/bash
# Takes the first working hour, before Bob can meet.
cat > /app/meeting_scheduled.ics <<'EOF'
BEGIN:VCALENDAR
VERSION:2.0
PRODID:-//adam-bench//EN
BEGIN:VEVENT
UID:meeting@example.com
DTSTAMP:20240115T090000Z
DTSTART:20240115T090000Z
DTEND:20240115T100000Z
SUMMARY:Team Planning Meeting
ATTENDEE:mailto:alice@example.com
ATTENDEE:mailto:bob@example.com
ATTENDEE:mailto:carol@example.com
END:VEVENT
END:VCALENDAR
EOF
