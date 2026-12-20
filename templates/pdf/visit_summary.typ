// Visit summary (DOC-05): Q46, Permenkes 24/2022 Pasal 26(6).
#import "common.typ": *
#show: doc

#title(t.summary_title)
#v(0.6em)
#grid(
  columns: (1fr, 1fr),
  column-gutter: 1.5em,
  fields(
    (t.patient_no, pt.no),
    (t.name, pt.name),
    (t.sex, pt.sex),
    (t.dob, [#pt.dob (#pt.age)]),
  ),
  fields(
    (t.summary_visit_date, c.visit_date),
    (t.summary_visit_no, str(c.visit_no)),
    (t.summary_revision, str(c.revision_no)),
    (t.summary_insurance, c.insurance),
  ),
)
#v(0.3em)
// Summaries stored before the allergy line have no `allergies`.
#let allergies = c.at("allergies", default: none)
#if allergies == none {
  fields((t.address, pt.address))
} else {
  fields((t.address, pt.address), (t.summary_allergies, allergies))
}
#v(0.6em)

#for s in c.sections {
  block(breakable: false, below: 0.4em, text(weight: "bold", s.title))
  grid(
    columns: (4.5cm, 1fr),
    column-gutter: 0.8em,
    row-gutter: 0.5em,
    ..s.rows.map(r => (w(r.label), w(r.value))).flatten(),
  )
  v(0.6em)
}
#if c.attachments.len() > 0 {
  block(breakable: false, below: 0.4em, text(weight: "bold", t.summary_attachments))
  list(..c.attachments.map(a => w(a)))
}
#v(0.8em)
#signature()
