-- Drug list seed (D-022, D-083): the workbook's drug pick list (RESEP!A60:A163, names and
-- strengths only), normalized to one row per drug, strength and dosage form. Spelling fixes,
-- merged variants and dosage forms are listed in D-083 for the dentist's review; Admin
-- completes signa, quantity and KFA codes in Settings.
INSERT INTO drug (name, strength, dosage_form) VALUES
('Albiotin', '150 mg', 'capsule'),
('Albiotin', '300 mg', 'capsule'),
('Aloclair', '', 'mouthwash'),
('Amoxan', '500 mg', 'capsule'),
('Amoxan', '', 'syrup'),
('Amoxicillin', '500 mg', 'capsule'),
('Amoxicillin', '', 'syrup'),
('Analsik', '500 mg', 'tablet'),
('Antalgin', '500 mg', 'tablet'),
('Asam mefenamat', '500 mg', 'tablet'),
('Betadine', '', 'mouthwash'),
('Caflam', '50 mg', 'tablet'),
('Cataflam', '50 mg', 'tablet'),
('Cindala', '300 mg', 'capsule'),
('Clindamycin', '150 mg', 'capsule'),
('Clindamycin', '300 mg', 'capsule'),
('Clindamycin', '', 'syrup'),
('Danalgin', '500 mg', 'tablet')
ON CONFLICT DO NOTHING;
