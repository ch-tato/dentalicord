// Informed consent (DOC-04): D-019, D-020 (wet signatures), D-081.
#import "common.typ": *
#show: doc

#let box-mark = box(width: 0.8em, height: 0.8em, stroke: 0.6pt, baseline: 0.1em)

#title(t.consent_title)
#align(center)[#t.number: #data.number]
#v(0.6em)

#text(weight: "bold", t.consent_part1)
#v(0.2em)
#fields(
  (t.consent_dentist, lh.dentist_name),
  (t.consent_informant, lh.dentist_name),
  (t.consent_recipient, c.signer.name),
)
#v(0.4em)
#table(
  columns: (auto, auto, 1fr, auto),
  stroke: 0.4pt,
  inset: 4pt,
  align: (right, left, left, center),
  table.header([*#t.line_no*], [*#t.consent_col_item*], [*#t.consent_col_content*], [*#t.consent_col_tick*]),
  ..c.items.enumerate().map(((i, it)) => (
    str(i + 1),
    it.label,
    w(it.content),
    if it.given [✓] else [],
  )).flatten(),
)
#v(0.4em)
#block(breakable: false, grid(
  columns: (1fr, 1fr),
  column-gutter: 1.5em,
  [#text(9.5pt, t.consent_informed) #v(0.4em) #sign-slot(t.consent_dentist_sign, lh.dentist_name)],
  [#text(9.5pt, t.consent_received) #v(0.4em) #sign-slot(t.consent_signer, c.signer.name)],
))

#v(1em)
#text(weight: "bold", t.consent_part2)
#v(0.2em)
#t.consent_undersigned
#pad(left: 1em, fields(
  (t.name, c.signer.name),
  (t.age, c.signer.age),
  (t.address, c.signer.address),
  (t.consent_relationship, c.signer.relationship),
))
#v(0.4em)
#t.consent_declare #h(0.6em) #box-mark #t.consent_agree #h(1em) #box-mark #t.consent_refuse
#v(0.2em)
#t.consent_procedure:
#pad(left: 1em, strong(w(c.procedure)))
#t.consent_patient
#pad(left: 1em, fields(
  (t.name, pt.name),
  (t.age, pt.age),
  (t.patient_no, pt.no),
  (t.address, pt.address),
))
#if c.bpjs_not_covered != none {
  v(0.3em)
  [#strong(t.consent_not_covered) #w(c.bpjs_not_covered)]
}
#v(0.4em)
#par(justify: true, t.consent_statement)
#v(0.4em)
#block(breakable: false)[
  #align(right, w(data.place_date))
  #v(0.4em)
  #grid(
    columns: (1fr, 1fr),
    row-gutter: 1.2em,
    sign-slot(t.consent_signer, c.signer.name),
    sign-slot(t.consent_dentist_sign, lh.dentist_name),
    sign-slot([#t.consent_witness 1], c.witnesses.at(0, default: none)),
    sign-slot([#t.consent_witness 2], c.witnesses.at(1, default: none)),
  )
]
