// Shared layout of every printed document (G-05, D-033, D-034).
// Input: `sys.inputs.data` (the document snapshot as JSON), `sys.inputs.void` (print the
// "BATAL" mark), `sys.inputs.logo` (logo bytes, optional). All printed text, labels
// included, comes from the snapshot.

#let data = json(bytes(sys.inputs.data))
#let is-void = sys.inputs.at("void", default: false)
#let logo = sys.inputs.at("logo", default: none)
#let t = data.t
#let lh = data.lh
#let pt = data.patient
#let c = data.c

// Lets long unbroken words (codes, typing slips) wrap instead of running off the page.
#let w(s) = {
  if s == none { return "" }
  if type(s) == content { return s }
  let s = str(s)
  s
    .split(" ")
    .map(word => if word.clusters().len() > 24 { word.clusters().join("\u{200B}") } else { word })
    .join(" ")
}

// Non-empty lines joined with line breaks.
#let lines(..xs) = {
  let xs = xs.pos().filter(x => x != none and x != "")
  xs.map(x => [#x]).join(linebreak())
}

#let letterhead() = {
  let head = [
    #text(16pt, weight: "bold", w(lh.dentist_name))
    #if lh.sip != "" [ \ #t.sip: #w(lh.sip)]
  ]
  if logo != none {
    grid(
      columns: (2.4cm, 1fr, 2.4cm),
      align: (left + horizon, center + horizon, left),
      image(logo, height: 2cm, width: 2.4cm, fit: "contain"),
      head,
      [],
    )
  } else {
    align(center, head)
  }
  v(0.3em)
  set text(9.5pt)
  let office = lines(
    text(weight: "bold", t.office),
    w(lh.office_name),
    w(lh.office_address),
    w(lh.office_city),
    if lh.office_phone != "" [#t.phone #w(lh.office_phone)],
  )
  let practice = lines(
    text(weight: "bold", t.practice),
    w(lh.practice_address),
    w(lh.practice_city),
    if lh.practice_phone != "" [#t.mobile #w(lh.practice_phone)],
    if lh.email != "" [#t.email: #w(lh.email)],
  )
  if lh.show_office {
    grid(columns: (1fr, 1fr), column-gutter: 1.5em, office, align(right, practice))
  } else {
    align(right, practice)
  }
  v(0.1em)
  line(length: 100%, stroke: 1.2pt)
  v(-0.75em)
  line(length: 100%, stroke: 0.4pt)
  v(0.4em)
}

// Page setup and letterhead; every template starts with `#show: doc`.
#let doc(body) = {
  let name = data.at("doc_name", default: data.type)
  set document(title: if data.number != none [#name #data.number] else { name })
  set page(
    paper: "a4",
    margin: (x: 2cm, top: 2cm, bottom: 2cm),
    header: context {
      if counter(page).get().first() > 1 {
        set text(9pt)
        [#if data.number != none { data.number } #h(1fr) #t.page #counter(page).display("1 / 1", both: true)]
      }
    },
    footer: context {
      if counter(page).final().first() > 1 and counter(page).get().first() == 1 {
        set text(9pt)
        align(right)[#t.page #counter(page).display("1 / 1", both: true)]
      }
    },
    background: if is-void {
      rotate(-40deg, text(120pt, weight: "bold", fill: rgb(200, 0, 0, 70), t.void))
    },
  )
  set text(font: "Libertinus Serif", size: 11pt, lang: "id")
  set par(leading: 0.6em)
  letterhead()
  body
}

#let title(s) = align(center, text(13pt, weight: "bold", s))

// Label : value rows.
#let fields(..rows) = grid(
  columns: (auto, auto, 1fr),
  column-gutter: 0.5em,
  row-gutter: 0.65em,
  ..rows.pos().map(((k, v)) => (k, ":", w(v))).flatten(),
)

// "<city>, <date>" and the dentist's name under space for a wet signature.
#let signature() = block(breakable: false, width: 100%, align(right, block(width: 7.5cm, align(center)[
  #w(data.place_date)
  #v(2.2cm)
  #underline(text(weight: "bold", w(lh.dentist_name)))
])))

// A labelled signature slot: label, space, name.
#let sign-slot(label, name) = align(center)[
  #label
  #v(2cm)
  #if name != none and name != "" [(#w(name))] else [( #box(width: 4cm, repeat[.]) )]
]
