package addon

import (
	"regexp"

	"github.com/invopop/gobl/bill"
	"github.com/invopop/gobl/cbc"
	"github.com/invopop/gobl/i18n"
	"github.com/invopop/gobl/org"
	"github.com/invopop/gobl/pkg/here"
)

// Identity keys that say where a sale happened. Both go in the payment's
// ordering identities, as free values belong in identities, not extensions.
const (
	// IdentityKeyUnit is the recording unit (evidenční jednotka) of the sale.
	IdentityKeyUnit cbc.Key = "cz-eet-unit"
	// IdentityKeyDevice is the end device (pokladní zařízení) of the sale.
	IdentityKeyDevice cbc.Key = "cz-eet-device"
)

// Code patterns of the identities, the id_jednotky and id_pokl masks of the
// EET schema.
var (
	unitPattern   = regexp.MustCompile(`^[1-9][0-9]{0,8}$`)
	devicePattern = regexp.MustCompile(`^[0-9a-zA-Z\.,:;/#\-_ ]{1,20}$`)
)

var orderingIdentityUsage = &cbc.Usage{
	Keys:    []cbc.Key{V1},
	Schemas: []string{org.ShortSchemaIdentity},
	Paths:   []string{"$.ordering.identities[*]"},
}

var identities = []*cbc.Definition{
	{
		Key: IdentityKeyUnit,
		Name: i18n.String{
			i18n.EN: "EET: Recording Unit",
			i18n.CS: "EET: Evidenční jednotka",
		},
		Desc: i18n.String{
			i18n.EN: here.Doc(`
				Number of the recording unit (evidenční jednotka) where the sale happened,
				such as a shop, a stall or an e-shop, as the merchant registered it in the
				Financial Administration's DIS+ portal. Sent as ~id_jednotky~.

				DIS+ numbers have at least two digits and end in 1, 2, 3 or 4. EET also
				records a sale with any other number from 1 to 999999999, and adds
				warning 6 to its confirmation.

				~~~js
				"ordering": {
					"identities": [
						{ "key": "cz-eet-unit", "code": "303" },
						{ "key": "cz-eet-device", "code": "POS-1" }
					]
				}
				~~~
			`),
		},
		Pattern: unitPattern.String(),
		Usage:   orderingIdentityUsage,
	},
	{
		Key: IdentityKeyDevice,
		Name: i18n.String{
			i18n.EN: "EET: Device",
			i18n.CS: "EET: Pokladní zařízení",
		},
		Desc: i18n.String{
			i18n.EN: here.Doc(`
				Identifier of the end device (pokladní zařízení) that took the payment,
				unique within its recording unit: up to 20 letters, digits, spaces or
				~. , : ; / # - _~. Every device needs its own identifier, also when a
				shared server sends the messages. Sent as ~id_pokl~.
			`),
		},
		Pattern: devicePattern.String(),
		Usage:   orderingIdentityUsage,
	},
}

// UnitID is the code of the payment's cz-eet-unit ordering identity, the
// way EET receives it as id_jednotky, or empty without one.
func UnitID(pmt *bill.Payment) string {
	return orderingIdentity(pmt, IdentityKeyUnit).String()
}

// DeviceID is the code of the payment's cz-eet-device ordering identity, the
// way EET receives it as id_pokl, or empty without one.
func DeviceID(pmt *bill.Payment) string {
	return orderingIdentity(pmt, IdentityKeyDevice).String()
}

// orderingIdentity skips nil identities, which GOBL's IdentityForKey reads.
func orderingIdentity(pmt *bill.Payment, key cbc.Key) cbc.Code {
	if pmt == nil || pmt.Ordering == nil {
		return ""
	}
	for _, id := range pmt.Ordering.Identities {
		if id != nil && id.Key == key {
			return id.Code
		}
	}
	return ""
}
