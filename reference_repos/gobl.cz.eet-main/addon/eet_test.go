package addon_test

import (
	"testing"

	"github.com/invopop/gobl.cz.eet/addon"
	"github.com/invopop/gobl/bill"
	"github.com/invopop/gobl/cbc"
	"github.com/invopop/gobl/head"
	"github.com/invopop/gobl/i18n"
	"github.com/invopop/gobl/org"
	"github.com/invopop/gobl/tax"
	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
)

func TestAddonRegistered(t *testing.T) {
	def := tax.AddonForKey(addon.V1)
	require.NotNil(t, def)
	assert.Equal(t, "Czech Republic EET 2.0", def.Name.In(i18n.EN))
}

func TestDefinitionsRegistered(t *testing.T) {
	for _, key := range []cbc.Key{addon.ExtKeyMultipleTaxpayers, addon.ExtKeyPrepaidLoad} {
		ext := tax.ExtensionForKey(key)
		require.NotNil(t, ext, key)
		assert.Equal(t, []cbc.Key{addon.V1}, ext.Usage.Keys)
	}
	assert.Equal(t, cbc.Key("eet-pok"), addon.StampPOK)
	stamp := head.StampDefFor(addon.StampPOK)
	require.NotNil(t, stamp)
	assert.Equal(t, "EET: Confirmation Code (POK)", stamp.Name.In(i18n.EN))
}

// Each extension's usage names the schema the addon reads it from.
func TestExtensionUsage(t *testing.T) {
	tests := map[cbc.Key][]string{
		addon.ExtKeyMultipleTaxpayers: {bill.ShortSchemaPayment},
		addon.ExtKeyPrepaidLoad:       {bill.ShortSchemaPaymentLine},
	}
	for key, schemas := range tests {
		t.Run(key.String(), func(t *testing.T) {
			def := tax.ExtensionForKey(key)
			require.NotNil(t, def)
			require.NotNil(t, def.Usage)
			assert.Equal(t, []cbc.Key{addon.V1}, def.Usage.Keys)
			assert.ElementsMatch(t, schemas, def.Usage.Schemas)
		})
	}
}

// The addon has no tags: what changes the message is in extensions.
func TestNoTags(t *testing.T) {
	def := tax.AddonForKey(addon.V1)
	require.NotNil(t, def)
	assert.Empty(t, def.Tags)
}

// The unit and device are identities of the addon, read from the payment's
// ordering.
func TestIdentitiesRegistered(t *testing.T) {
	def := tax.AddonForKey(addon.V1)
	require.NotNil(t, def)
	keys := make([]cbc.Key, 0, len(def.Identities))
	for _, id := range def.Identities {
		keys = append(keys, id.Key)
		require.NotNil(t, id.Usage)
		assert.Equal(t, []cbc.Key{addon.V1}, id.Usage.Keys)
		assert.Equal(t, []string{org.ShortSchemaIdentity}, id.Usage.Schemas)
		assert.Equal(t, []string{"$.ordering.identities[*]"}, id.Usage.Paths)
	}
	assert.Equal(t, []cbc.Key{addon.IdentityKeyUnit, addon.IdentityKeyDevice}, keys)
	assert.Nil(t, tax.ExtensionForKey("cz-eet-unit"))
	assert.Nil(t, tax.ExtensionForKey("cz-eet-device"))
}
