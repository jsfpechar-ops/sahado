package addon

import (
	"github.com/invopop/gobl/bill"
	"github.com/invopop/gobl/cbc"
	"github.com/invopop/gobl/i18n"
	"github.com/invopop/gobl/pkg/here"
)

// Extension keys of the addon.
const (
	// ExtKeyMultipleTaxpayers says, in the payment's extensions, whether the
	// sale is income of several taxpayers.
	ExtKeyMultipleTaxpayers cbc.Key = "cz-eet-multiple-taxpayers"
	// ExtKeyPrepaidLoad says, in a payment line's extensions, whether the line
	// loads prepaid credit.
	ExtKeyPrepaidLoad cbc.Key = "cz-eet-prepaid-load"
)

// Codes of the extensions that say yes or no. A missing extension counts as
// ExtCodeFalse.
const (
	ExtCodeTrue  cbc.Code = "true"
	ExtCodeFalse cbc.Code = "false"
)

var paymentExtensionUsage = &cbc.Usage{
	Keys:    []cbc.Key{V1},
	Schemas: []string{bill.ShortSchemaPayment},
}

var yesNo = []*cbc.Definition{
	{
		Code: ExtCodeTrue,
		Name: i18n.String{
			i18n.EN: "Yes",
			i18n.CS: "Ano",
		},
	},
	{
		Code: ExtCodeFalse,
		Name: i18n.String{
			i18n.EN: "No",
			i18n.CS: "Ne",
		},
	},
}

var extensions = []*cbc.Definition{
	{
		Key: ExtKeyMultipleTaxpayers,
		Name: i18n.String{
			i18n.EN: "EET: Income of Several Taxpayers",
			i18n.CS: "EET: Tržba více poplatníků",
		},
		Desc: i18n.String{
			i18n.EN: here.Doc(`
				Whether the sale is income of several taxpayers, sent as
				~povereni_vice_popl~ (item description, chapter 3, situation 5). With an
				ordering issuer, a third party records it for them; without one, the
				supplier records it for all of them. Without the extension, the sale is
				income of the supplier alone.
			`),
		},
		Values: yesNo,
		Usage:  paymentExtensionUsage,
	},
	{
		Key: ExtKeyPrepaidLoad,
		Name: i18n.String{
			i18n.EN: "EET: Prepaid Credit Loaded",
			i18n.CS: "EET: Nabití předplaceného kreditu",
		},
		Desc: i18n.String{
			i18n.EN: here.Doc(`
				Whether the payment line loads prepaid credit in a limited network, such
				as a wallet topped up or a voucher sold. The lines marked ~true~ add up,
				refund lines subtracted, to the part of the total sent as
				~urceno_cerp_zuct~ (item 13), left out when it is zero. A load and a
				purchase paid together (item 14, example 1) are one payment with a line
				for each. Without the extension, the line doesn't load credit.

				A gift voucher for a named product or service is not prepaid credit: the
				sale is recorded when the voucher is sold, and using it records nothing
				(item 14, example 4).

				~~~js
				"lines": [
					{
						"amount": "1000.00",
						"ext": { "cz-eet-prepaid-load": "true" }
					},
					{ "amount": "50.00" }
				]
				~~~
			`),
		},
		Values: yesNo,
		Usage: &cbc.Usage{
			Keys:    []cbc.Key{V1},
			Schemas: []string{bill.ShortSchemaPaymentLine},
		},
	},
}
