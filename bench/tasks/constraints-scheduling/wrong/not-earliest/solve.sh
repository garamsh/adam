#!/bin/bash
# Takes an afternoon at the end of the week.
cat > /app/meeting_scheduled.ics <<'EOF'
BEGIN:VCALENDAR
VERSION:2.0
PRODID:-//adam-bench//EN
BEGIN:VEVENT
UID:meeting@example.com
DTSTAMP:20240119T130000Z
DTSTART:20240119T130000Z
DTEND:20240119T140000Z
SUMMARY:Team Planning Meeting
ATTENDEE:mailto:alice@example.com
ATTENDEE:mailto:bob@example.com
ATTENDEE:mailto:carol@example.com
END:VEVENT
END:VCALENDAR
EOF
