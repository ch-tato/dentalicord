// Surat sakit (sick-leave letter, DOC-03): D-059.
#import "common.typ": *
#show: doc

#title(underline(t.sick_title))
#align(center)[#t.number: #data.number]
#v(1.2em)

#t.sick_intro
#v(0.4em)
#pad(left: 1em, fields(
  (t.name, pt.name),
  (t.dob, pt.dob),
  (t.address, pt.address),
  (t.occupation, pt.occupation),
))
#v(0.8em)
#strong(c.wording)
#v(0.4em)
#pad(left: 1em, fields(
  (t.sick_duration, c.days_text),
  (t.sick_start, c.start),
  (t.sick_end, c.end),
))
#v(0.8em)
#t.sick_closing
#v(1em)
#signature()
